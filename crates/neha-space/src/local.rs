//! The path root used only by a host-native Space.
//!
//! Startup owns the Home and constructs [`LocalSandboxRoot`] after it has
//! opened the record. A Worker-backed or containerized deployment receives
//! none, so its command surface and Run pumps hold no local Workspace path.

use std::path::{Path, PathBuf};

use neha::id::Id;
use neha_record::state::BotView;

use crate::home::Home;

/// The local directories a process-local Hosted Computer sandbox may use.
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
    ///
    /// A Bot recorded before folder names were locked keeps using its own
    /// identifier, so its existing files stay where they are.
    #[must_use]
    pub(crate) fn bot_workspace_dir(&self, computer: Id, bot: &BotView) -> PathBuf {
        self.workspace_dir(computer)
            .join(bot.effective_workspace_dir().as_ref())
    }
}
