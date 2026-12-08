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
    /// Every root a `stdio` server's sandbox denies.
    ///
    /// The Space home always comes first. A Hosted Deployment adds its
    /// deployment root, because the Control Plane's host key and databases
    /// live beside the Space homes rather than inside one.
    private_roots: Vec<PathBuf>,
}

impl LocalPluginRoot {
    /// Constructs the local package root at the startup composition root.
    pub(crate) fn from_home(home: &Home) -> Self {
        let space_home = home.root().to_path_buf();
        Self {
            private_roots: vec![space_home.clone()],
            space_home,
        }
    }

    /// Adds one deployment-level root the sandbox must deny.
    ///
    /// A Hosted Deployment keeps the Control Plane's host key and databases
    /// under this root, beside the Space homes. The path is canonicalized so
    /// the profile compares the same spelling the kernel resolves, and a root
    /// already present is not added twice.
    pub(crate) fn with_private_roots(mut self, roots: impl IntoIterator<Item = PathBuf>) -> Self {
        for root in roots {
            let root = std::fs::canonicalize(&root).unwrap_or(root);
            if !self.private_roots.contains(&root) {
                self.private_roots.push(root);
            }
        }
        self
    }

    /// Returns the Space home a `stdio` sandbox must not expose.
    #[must_use]
    pub(crate) fn space_home(&self) -> &Path {
        &self.space_home
    }

    /// Returns every root a `stdio` sandbox must deny, Space home first.
    #[must_use]
    pub(crate) fn private_roots(&self) -> &[PathBuf] {
        &self.private_roots
    }

    /// Returns the persistent data directory of one installed Package.
    #[must_use]
    pub(crate) fn plugin_data_dir(&self, name: &str) -> PathBuf {
        self.space_home.join("plugin-data").join(name)
    }
}

#[cfg(test)]
mod tests {
    use super::LocalPluginRoot;
    use crate::home::Home;

    #[test]
    fn a_deployment_root_is_added_after_the_space_home_once() {
        let directory = tempfile::tempdir().unwrap();
        let space = directory.path().join("space");
        let deployment = directory.path().join("deployment");
        std::fs::create_dir_all(&deployment).unwrap();
        let home = Home::open(&space).unwrap();

        let root = LocalPluginRoot::from_home(&home);
        assert_eq!(root.private_roots(), &[home.root().to_path_buf()]);

        let deployment = std::fs::canonicalize(&deployment).unwrap();
        let root = root.with_private_roots([deployment.clone()]);
        assert_eq!(
            root.private_roots(),
            &[home.root().to_path_buf(), deployment.clone()],
            "the Space home stays first and the deployment root follows"
        );

        let root = root.with_private_roots([deployment.clone(), deployment.clone()]);
        assert_eq!(
            root.private_roots()
                .iter()
                .filter(|path| *path == &deployment)
                .count(),
            1,
            "a root added twice is denied once"
        );
    }
}
