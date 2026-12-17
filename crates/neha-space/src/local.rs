//! The path roots used only by a host-native Space.
//!
//! Startup owns the Home and constructs these values after it has opened the
//! record. A Worker-backed or containerized deployment receives no
//! [`LocalSandboxRoot`], so its command surface and Run pumps hold no local
//! Workspace path; a deployment that may not run `stdio` MCP servers receives
//! no [`LocalPluginRoot`], so its command surface holds no package-data path.

use std::path::{Path, PathBuf};

use neha::id::Id;
pub use neha_mcp::local::LocalPluginRoot;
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

/// Constructs [`LocalPluginRoot`] from a Space [`Home`] and its local
/// configuration directory.
#[must_use]
pub(crate) fn local_plugin_root(home: &Home) -> LocalPluginRoot {
    LocalPluginRoot::from_space_home(
        home.root().to_path_buf(),
        crate::identity::ticket::configuration_directory(home),
    )
}

#[cfg(test)]
mod tests {
    use super::local_plugin_root;
    use crate::home::Home;

    #[test]
    fn from_home_denies_the_space_home_and_configuration_directory() {
        let directory = tempfile::tempdir().unwrap();
        let space = directory.path().join("space");
        let configuration = directory.path().join("config").join("neha");
        std::fs::create_dir_all(&configuration).unwrap();
        let home = Home::open_with_ticket_directory(&space, &configuration).unwrap();
        let configuration = std::fs::canonicalize(&configuration).unwrap();

        let root = local_plugin_root(&home);
        assert_eq!(
            root.private_roots(),
            &[home.root().to_path_buf(), configuration],
            "the Space home comes first and the configuration directory follows"
        );
    }
}
