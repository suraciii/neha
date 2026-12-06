//! The actions a Computer can run and what they return.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Picture;
use crate::screen_driver::ScreenCommand;

/// One action a Bot asks its Computer to run.
///
/// The channel's wire spelling is [`WireAction`](crate::channel::WireAction);
/// this type's own Serde shape is for tests and local transports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Runs a POSIX shell command in the workspace.
    Shell {
        /// The command line.
        command: String,
    },
    /// Reads a file in the workspace.
    ReadFile {
        /// The path, relative to the workspace or absolute inside it.
        path: String,
    },
    /// Writes a file in the workspace.
    WriteFile {
        /// The path, relative to the workspace or absolute inside it.
        path: String,
        /// The content.
        content: String,
    },
    /// Lists a directory in the workspace.
    ListFiles {
        /// The path, relative to the workspace or absolute inside it.
        path: String,
    },
    /// Reads the Bot's screen, or touches it.
    ///
    /// A Bot on a Hosted Computer has a desktop of its own; this is how it
    /// looks at that desktop and works it. A Computer without a screen refuses
    /// the action instead of pretending.
    Screen {
        /// What to do on the screen.
        command: ScreenCommand,
    },
    /// Runs a script the Space delivered.
    ///
    /// A fenced Computer mounts the exact bytes read-only inside its sandbox
    /// and runs them; the script never lives in the Workspace.
    RunScript {
        /// The file name the script runs under: one path component.
        name: String,
        /// The script's bytes.
        content: String,
        /// The arguments passed after the script path.
        arguments: Vec<String>,
    },
}

pub use neha::record::ShellOutput;

/// How an action ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    /// The action did what it was asked.
    Succeeded,
    /// The action returned an error.
    Failed,
    /// The action ran past its time limit and was killed.
    TimedOut,
    /// The action's result never returned.
    Unknown,
}

/// The text an action produced, with its truncation details.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// The text the Model reads.
    pub text: String,
    /// Whether bytes were dropped from the middle.
    pub truncated: bool,
    /// How many bytes were dropped.
    pub omitted_bytes: u64,
    /// Structured shell data, present for a normally returned shell command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<Box<ShellOutput>>,
}

impl ToolOutput {
    /// Builds an output that was not truncated.
    #[must_use]
    pub fn full(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            truncated: false,
            omitted_bytes: 0,
            shell: None,
        }
    }
}

/// What an action returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    /// How the action ended.
    pub status: ActionStatus,
    /// What the action printed.
    pub output: ToolOutput,
    /// The failure, when the action failed or timed out.
    pub error: Option<String>,
}

impl ActionResult {
    /// Builds a successful result.
    #[must_use]
    pub fn succeeded(output: ToolOutput) -> Self {
        Self {
            status: ActionStatus::Succeeded,
            output,
            error: None,
        }
    }

    /// Builds a failed result.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            status: ActionStatus::Failed,
            output: ToolOutput::full(message.clone()),
            error: Some(message),
        }
    }
}

/// Why a File byte transfer did not finish.
///
/// An action's outcome is always a value, even when no value is possible: a
/// [`Failed`](Self::Failed) transfer was answered and the run may continue,
/// while a [`Lost`](Self::Lost) one never got its answer, so whether the bytes
/// moved is unknown and the run must stop.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ByteError {
    /// The Computer tried and refused; the run may continue.
    #[error("{0}")]
    Failed(String),
    /// The Computer did not answer within its time limit.
    #[error("{0}")]
    TimedOut(String),
    /// The answer never came back, so the outcome is unknown.
    #[error("{0}")]
    Lost(String),
}

/// The seam every Computer implementation provides.
pub trait ComputerRuntime {
    /// Runs one action.
    fn execute(&self, action: Action) -> impl std::future::Future<Output = ActionResult> + Send;

    /// Takes the picture the last action returned, when it made one.
    ///
    /// The caller takes it once, right after the action returns. A runtime that
    /// carries no picture returns `None`.
    fn take_picture(&self) -> Option<Picture> {
        None
    }

    /// Reads a file's bytes from the workspace.
    ///
    /// [`ByteError::Lost`] means the answer never came back and whether the
    /// bytes moved is unknown; the caller must end the run.
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ByteError>> + Send;

    /// Writes bytes to a file in the workspace, creating its parent directories.
    ///
    /// [`ByteError::Lost`] means the answer never came back and whether the
    /// bytes moved is unknown; the caller must end the run.
    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), ByteError>> + Send;
}
