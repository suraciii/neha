//! The path roots used only by a host-native Space.
//!
//! Startup owns the Home and constructs these values after it has opened the
//! record. A Worker-backed or containerized deployment receives no
//! [`LocalSandboxRoot`], so its command surface and Run pumps hold no local
//! Workspace path; a deployment that may not run `stdio` MCP servers receives
//! no [`LocalPluginRoot`], so its command surface holds no package-data path.

use std::path::{Path, PathBuf};

use neha::id::Id;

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
    #[must_use]
    pub(crate) fn bot_workspace_dir(&self, computer: Id, bot: Id) -> PathBuf {
        self.workspace_dir(computer).join(bot.to_string())
    }
}

/// The local directory a `stdio` MCP server's data lives in.
///
/// This root deliberately exposes no Workspace path: a Space that may run a
/// `stdio` server does not thereby hold the Hosted Computer's Workspace.
/// [`LocalSandboxRoot`] owns that boundary, and a deployment may have either,
/// both, or neither.
#[derive(Clone, Debug)]
pub(crate) struct LocalPluginRoot {
    space_home: PathBuf,
}

impl LocalPluginRoot {
    /// Constructs the local package root at the startup composition root.
    pub(crate) fn from_home(home: &Home) -> Self {
        Self {
            space_home: home.root().to_path_buf(),
        }
    }

    /// Returns the Space home a `stdio` sandbox must not expose.
    #[must_use]
    pub(crate) fn space_home(&self) -> &Path {
        &self.space_home
    }

    /// Returns the persistent data directory of one installed Package.
    #[must_use]
    pub(crate) fn plugin_data_dir(&self, name: &str) -> PathBuf {
        self.space_home.join("plugin-data").join(name)
    }
}
