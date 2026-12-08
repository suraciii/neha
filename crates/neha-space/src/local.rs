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
    /// The Space home always comes first, then the Neha configuration
    /// directory that holds Local tickets, `computer.json`, and other Space
    /// credentials. A Hosted Deployment adds its deployment root, because the
    /// Control Plane's host key and databases live beside the Space homes
    /// rather than inside one.
    private_roots: Vec<PathBuf>,
}

impl LocalPluginRoot {
    /// Constructs the local package root at the startup composition root.
    pub(crate) fn from_home(home: &Home) -> Self {
        let space_home = home.root().to_path_buf();
        let mut private_roots = vec![space_home.clone()];
        // The configuration directory holds the Local ticket a `stdio` server
        // could otherwise exchange for an Owner Computer, and the CLI's
        // `computer.json` with every Space's pairing token. It is usually
        // outside the Space home, so it needs its own deny rule.
        if let Some(configuration) = crate::identity::ticket::configuration_directory(home) {
            let configuration = resolve_private_root(&configuration);
            if configuration.is_absolute() && !private_roots.contains(&configuration) {
                private_roots.push(configuration);
            }
        }
        Self {
            private_roots,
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
            let root = resolve_private_root(&root);
            if root.is_absolute() && !self.private_roots.contains(&root) {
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

/// Resolves a private root to the path a Seatbelt profile should name.
///
/// A private root may not exist yet: the Neha configuration directory is
/// absent until a ticket or a credential is first written, and it must still
/// be denied. The nearest existing ancestor is canonicalized and the missing
/// components are appended, so a path under macOS's `/var` link becomes the
/// `/private/var` path the kernel resolves instead of a spelling the profile
/// would never match.
pub(crate) fn resolve_private_root(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&current) {
            let mut resolved = canonical;
            for component in missing.iter().rev() {
                resolved.push(component);
            }
            return resolved;
        }
        let Some(name) = current.file_name().map(std::ffi::OsString::from) else {
            return path.to_path_buf();
        };
        let Some(parent) = current.parent() else {
            return path.to_path_buf();
        };
        missing.push(name);
        current = parent.to_path_buf();
    }
}

#[cfg(test)]
mod tests {
    use super::{LocalPluginRoot, resolve_private_root};
    use crate::home::Home;

    #[test]
    fn the_configuration_and_deployment_roots_are_added_once() {
        let directory = tempfile::tempdir().unwrap();
        let space = directory.path().join("space");
        let configuration = directory.path().join("config").join("neha");
        let deployment = directory.path().join("deployment");
        std::fs::create_dir_all(&configuration).unwrap();
        std::fs::create_dir_all(&deployment).unwrap();
        // The ticket directory is the deterministic test seam for the
        // directory production resolves from `XDG_CONFIG_HOME`/`HOME`.
        let home = Home::open_with_ticket_directory(&space, &configuration).unwrap();
        let configuration = std::fs::canonicalize(&configuration).unwrap();

        let root = LocalPluginRoot::from_home(&home);
        assert_eq!(
            root.private_roots(),
            &[home.root().to_path_buf(), configuration.clone()],
            "the Space home comes first and the configuration directory follows"
        );

        let deployment = std::fs::canonicalize(&deployment).unwrap();
        let root = root.with_private_roots([deployment.clone(), configuration.clone()]);
        assert_eq!(
            root.private_roots(),
            &[
                home.root().to_path_buf(),
                configuration.clone(),
                deployment.clone()
            ],
            "an already-denied configuration directory is not added twice"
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

    #[test]
    fn a_missing_configuration_directory_resolves_below_its_nearest_ancestor() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("config").join("neha");
        let resolved = resolve_private_root(&missing);
        assert!(resolved.is_absolute());
        assert!(resolved.ends_with("config/neha"), "{resolved:?}");
        assert!(
            resolved.starts_with(std::fs::canonicalize(directory.path()).unwrap()),
            "the nearest existing ancestor is canonicalized before the missing components"
        );
    }
}
