//! The path root used only by a process-local Hosted Computer sandbox.
//!
//! Startup owns the Home and constructs this value after it has opened the
//! record. Worker-backed deployments receive `None`, so their command surface
//! and Run pumps hold no local Workspace or Plugin-data path.

use std::path::{Path, PathBuf};

use neha::id::Id;

use crate::home::Home;

/// The local directories a process-local sandbox may use.
#[derive(Clone, Debug)]
pub(crate) struct LocalSandboxRoot {
    root: PathBuf,
}

impl LocalSandboxRoot {
    /// Constructs the local root at the startup composition root.
    pub(crate) fn from_home(home: &Home) -> Self {
        Self {
            root: home.root().to_path_buf(),
        }
    }

    /// Returns the Space home the sandbox must not expose.
    #[must_use]
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the root of one Computer's Workspace.
    #[must_use]
    pub(crate) fn workspace_dir(&self, computer: Id) -> PathBuf {
        self.root.join("workspaces").join(computer.to_string())
    }

    /// Returns one Bot's directory inside a Computer's Workspace.
    #[must_use]
    pub(crate) fn bot_workspace_dir(&self, computer: Id, bot: Id) -> PathBuf {
        self.workspace_dir(computer).join(bot.to_string())
    }

    /// Returns the persistent data directory of one installed Package.
    #[must_use]
    pub(crate) fn plugin_data_dir(&self, name: &str) -> PathBuf {
        self.root.join("plugin-data").join(name)
    }
}
