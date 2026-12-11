//! The runtime that drives one Bot on a real Computer.
//!
//! Every action and every File request crosses the Computer's channel, so the
//! runtime is the Space's end of that channel: it assigns a request id, waits
//! for the answer, and turns a channel that went away into a failure with the
//! same reason the Space shows a User.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use neha::id::Id;
use neha_computer::screen_driver::ScreenCommand;
use neha_computer::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, Picture, ToolOutput,
};

use crate::computer_link::{Answer, ComputerLink, PictureBytes};

/// How long past the tool timeout a real Computer may take to answer.
///
/// The Computer runs the same tool under the same limit; the grace covers the
/// frame crossing the channel so a slow machine is not reported as a timeout
/// before its own limit fires.
pub const TIMEOUT_GRACE: Duration = Duration::from_secs(5);

/// Whether an Action receives the run's Vault environment and file
/// credentials.
///
/// Only a shell and a skill script run a command that can read them. A File or
/// screen action has no shell to name them in, so its frame carries none and
/// its action records no Vault use.
#[must_use]
pub fn action_accepts_vault_delivery(action: &Action) -> bool {
    matches!(action, Action::Shell { .. } | Action::RunScript { .. })
}

/// A runtime whose work runs on a real Computer.
pub struct RemoteRuntime {
    link: Arc<ComputerLink>,
    /// The Bot whose folder the work uses.
    bot: Id,
    /// The Space-wide request counter.
    ids: Arc<AtomicU64>,
    /// How long one request may wait for its answer.
    timeout: Duration,
    /// The directory the run works in.
    working_dir: Option<String>,
    /// The owner-granted write access the run carries.
    access: neha_computer::channel::AccessFrame,
    /// A folder allowed for the next action only.
    once_grant: std::sync::Mutex<Option<String>>,
    /// A read-only folder allowed for the next action only.
    once_read_grant: std::sync::Mutex<Option<String>>,
    /// Environment entries the next action adds to its shell.
    ///
    /// The run replaces them before each action, so a Vault entry the User
    /// removes while the Bot works stops arriving at the next action.
    env: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// File credentials the next action writes into its sandbox.
    ///
    /// Like the environment entries, the run replaces the whole list before
    /// each action: a multi-line Vault entry the User removes stops arriving
    /// at the next one.
    secret_files: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// The picture the last action returned, until the loop takes it.
    ///
    /// One slot: the loop takes the picture right after the action that made
    /// it, before it runs another action.
    picture: std::sync::Mutex<Option<Picture>>,
}

impl RemoteRuntime {
    /// Builds a runtime over a live channel.
    #[must_use]
    pub fn new(link: Arc<ComputerLink>, bot: Id, ids: Arc<AtomicU64>, timeout: Duration) -> Self {
        Self {
            link,
            bot,
            ids,
            timeout,
            working_dir: None,
            access: neha_computer::channel::AccessFrame::default(),
            once_grant: std::sync::Mutex::new(None),
            once_read_grant: std::sync::Mutex::new(None),
            env: Arc::new(std::sync::Mutex::new(Vec::new())),
            secret_files: Arc::new(std::sync::Mutex::new(Vec::new())),
            picture: std::sync::Mutex::new(None),
        }
    }

    /// Returns the channel version the link this runtime sends over
    /// negotiated.
    ///
    /// A run checks it before delivering a Vault file credential: a Computer
    /// speaking an older version cannot receive one.
    #[must_use]
    pub fn channel_version(&self) -> u32 {
        self.link.channel_version()
    }

    /// Sets the directory this run's actions work in.
    #[must_use]
    pub fn with_working_dir(mut self, working_dir: impl Into<String>) -> Self {
        self.working_dir = Some(working_dir.into());
        self
    }

    /// Sets the owner-granted write access this run carries.
    #[must_use]
    pub fn with_access(mut self, access: neha_computer::channel::AccessFrame) -> Self {
        self.access = access;
        self
    }

    /// Sets the environment every shell action of this run sees.
    #[must_use]
    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.env = Arc::new(std::sync::Mutex::new(env));
        self
    }

    /// Replaces the environment for the next action on this runtime.
    pub fn set_env(&self, env: Vec<(String, String)>) {
        if let Ok(mut slot) = self.env.lock() {
            *slot = env;
        }
    }

    /// Sets the file credentials every shell action of this run can read.
    #[must_use]
    pub fn with_secret_files(mut self, secret_files: Vec<(String, String)>) -> Self {
        self.secret_files = Arc::new(std::sync::Mutex::new(secret_files));
        self
    }

    /// Replaces the file credentials for the next action on this runtime.
    ///
    /// Like [`set_env`](Self::set_env), the whole list is replaced: the
    /// Computer writes these files for one action and removes them when it
    /// ends.
    pub fn set_secret_files(&self, secret_files: Vec<(String, String)>) {
        if let Ok(mut slot) = self.secret_files.lock() {
            *slot = secret_files;
        }
    }

    /// Allows one extra folder for the next action only.
    #[must_use]
    pub fn with_once_grant(self, folder: impl Into<String>) -> Self {
        if let Ok(mut once) = self.once_grant.lock() {
            *once = Some(folder.into());
        }
        self
    }

    /// Allows one extra read-only folder for the next action only.
    #[must_use]
    pub fn with_once_read_grant(self, folder: impl Into<String>) -> Self {
        if let Ok(mut once) = self.once_read_grant.lock() {
            *once = Some(folder.into());
        }
        self
    }

    /// Returns the id for the next request.
    fn next_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed)
    }

    /// Records the picture one result carried, when the action may make one
    /// and it is a JPEG the loop can read.
    ///
    /// Only a screenshot or an image file read makes a picture: a paired
    /// Computer that answers another action with a JPEG must not make a Model
    /// read pixels it never asked for. The slot holds at most the last action's
    /// picture: an action that made none, failed, or timed out leaves none
    /// behind. A picture this build cannot use is ignored, because the action
    /// itself still succeeded and its result must not be lost over a broken
    /// image.
    fn keep_picture(
        &self,
        may_carry_picture: bool,
        status: ActionStatus,
        picture: Option<PictureBytes>,
    ) {
        let picture = picture
            .filter(|_| may_carry_picture && status == ActionStatus::Succeeded)
            .and_then(PictureBytes::into_picture);
        if let Ok(mut slot) = self.picture.lock() {
            *slot = picture;
        }
    }
}

impl RemoteRuntime {
    /// Runs one action, naming the screen generation a screen-input action was
    /// decided from.
    ///
    /// The Space reads the run's decision and refuses a stale input itself;
    /// the generation travels with the action so the Computer can refuse one
    /// whose screen changed between that read and the action's execution.
    #[allow(clippy::manual_async_fn)]
    pub fn execute_at(
        &self,
        action: Action,
        screen_generation: Option<u64>,
    ) -> impl std::future::Future<Output = ActionResult> + Send {
        async move {
            // The picture a result may carry belongs to this action alone, and
            // only a screenshot or an image file read makes one. The kind is
            // read before the action leaves, so nothing the answer says can
            // change it.
            let may_carry_picture = matches!(
                &action,
                Action::Screen {
                    command: ScreenCommand::Screenshot
                } | Action::ReadFile { .. }
            );
            let id = self.next_id();
            let mut access = self.access.clone();
            if let Ok(mut once) = self.once_grant.lock()
                && let Some(folder) = once.take()
            {
                access.write_roots.push(folder);
            }
            if let Ok(mut once) = self.once_read_grant.lock()
                && let Some(folder) = once.take()
            {
                access.read_roots.push(folder);
            }

            // Only a shell and a skill script run a command that can read the
            // Vault's values: a File or screen action would carry a secret it
            // can never use.
            let (env, secret_files) = if action_accepts_vault_delivery(&action) {
                (
                    self.env.lock().map(|env| env.clone()).unwrap_or_default(),
                    self.secret_files
                        .lock()
                        .map(|files| files.clone())
                        .unwrap_or_default(),
                )
            } else {
                (Vec::new(), Vec::new())
            };
            let answer = tokio::time::timeout(
                self.timeout,
                self.link.act_screen(
                    id,
                    self.bot,
                    action,
                    self.working_dir.as_deref(),
                    &access,
                    &env,
                    &secret_files,
                    screen_generation,
                ),
            )
            .await;
            // The picture belongs to the answer it arrived with, so no later
            // request can be credited with it. A cancelled or timed-out answer
            // carries none: its slot is cleared for the action that failed.
            let (result, picture) = match answer {
                Ok(Answer::ActionResult { result, picture }) => (result, picture),
                Ok(Answer::Bytes(_)) => (
                    ActionResult::failed("the Computer answered an action with bytes"),
                    None,
                ),
                Ok(Answer::Failed(message)) => (ActionResult::failed(message), None),
                Ok(Answer::Gone(message)) => (
                    ActionResult {
                        status: ActionStatus::Unknown,
                        output: ToolOutput::full(message.clone()),
                        error: Some(message),
                    },
                    None,
                ),
                Err(_) => (
                    ActionResult {
                        status: ActionStatus::TimedOut,
                        output: ToolOutput::full("timed out"),
                        error: Some("timed out".to_owned()),
                    },
                    None,
                ),
            };
            self.keep_picture(may_carry_picture, result.status, picture);
            result
        }
    }
}

impl ComputerRuntime for RemoteRuntime {
    // The trait promises a `Send` future; `async fn` would not state that.
    #[allow(clippy::manual_async_fn)]
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send {
        self.execute_at(action, None)
    }

    fn take_picture(&self) -> Option<Picture> {
        self.picture
            .lock()
            .ok()
            .and_then(|mut picture| picture.take())
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send {
        let path = path.to_owned();
        async move {
            let id = self.next_id();
            let answer = tokio::time::timeout(
                self.timeout,
                self.link.read(
                    id,
                    self.bot,
                    &path,
                    self.working_dir.as_deref(),
                    &self.access,
                ),
            )
            .await;
            match answer {
                Ok(Answer::Bytes(bytes)) => Ok(bytes),
                Ok(Answer::ActionResult { .. }) => Err(ByteError::Failed(
                    "the Computer answered a File take with an action result".to_owned(),
                )),
                Ok(Answer::Failed(message)) => Err(ByteError::Failed(message)),
                Ok(Answer::Gone(message)) => Err(ByteError::Lost(message)),
                Err(_) => Err(ByteError::TimedOut(
                    "the Computer did not answer in time".to_owned(),
                )),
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
            let id = self.next_id();
            let answer = tokio::time::timeout(
                self.timeout,
                self.link.write(id, self.bot, &path, bytes, &self.access),
            )
            .await;
            match answer {
                // A File delivery is acknowledged with no bytes back, or with
                // a successful action result.
                Ok(Answer::Bytes(_)) => Ok(()),
                Ok(Answer::ActionResult { result, .. })
                    if result.status == ActionStatus::Succeeded =>
                {
                    Ok(())
                }
                Ok(Answer::ActionResult { result, .. }) => {
                    Err(ByteError::Failed(result.error.unwrap_or_else(|| {
                        "the Computer refused the File".to_owned()
                    })))
                }
                Ok(Answer::Failed(message)) => Err(ByteError::Failed(message)),
                Ok(Answer::Gone(message)) => Err(ByteError::Lost(message)),
                Err(_) => Err(ByteError::TimedOut(
                    "the Computer did not answer in time".to_owned(),
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests;
