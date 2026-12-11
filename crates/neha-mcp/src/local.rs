//! The path roots used by host-native `stdio` MCP servers.
//!
//! Startup owns the Space home and constructs [`LocalPluginRoot`] after
//! opening the record. A deployment that may not run `stdio` MCP servers
//! receives no [`LocalPluginRoot`], so its command surface holds no
//! package-data path.

use std::path::{Path, PathBuf};

/// The local directory a `stdio` MCP server's data lives in.
///
/// This root deliberately exposes no Workspace path: a Space that may run a
/// `stdio` server does not thereby hold the Hosted Computer's Workspace.
#[derive(Clone, Debug)]
pub struct LocalPluginRoot {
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
    /// Constructs the local package root from a Space home path and optional
    /// configuration directory that holds local tickets and pairing tokens.
    #[must_use]
    pub fn from_space_home(space_home: PathBuf, configuration_directory: Option<PathBuf>) -> Self {
        let mut private_roots = vec![space_home.clone()];
        // The configuration directory holds the Local ticket a `stdio` server
        // could otherwise exchange for an Owner Computer, and the CLI's
        // `computer.json` with every Space's pairing token. It is usually
        // outside the Space home, so it needs its own deny rule.
        if let Some(configuration) = configuration_directory {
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

    /// Adds deployment-level roots the sandbox must deny.
    ///
    /// A Hosted Deployment keeps the Control Plane's host key and databases
    /// under this root, beside the Space homes. The path is canonicalized so
    /// the profile compares the same spelling the kernel resolves, and a root
    /// already present is not added twice.
    #[must_use]
    pub fn with_private_roots(mut self, roots: impl IntoIterator<Item = PathBuf>) -> Self {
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
    pub fn space_home(&self) -> &Path {
        &self.space_home
    }

    /// Returns every root a `stdio` sandbox must deny, Space home first.
    #[must_use]
    pub fn private_roots(&self) -> &[PathBuf] {
        &self.private_roots
    }

    /// Returns the persistent data directory of one installed Package.
    #[must_use]
    pub fn plugin_data_dir(&self, name: &str) -> PathBuf {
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
#[must_use]
pub fn resolve_private_root(path: &Path) -> PathBuf {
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

    #[test]
    fn the_configuration_and_deployment_roots_are_added_once() {
        let directory = tempfile::tempdir().unwrap();
        let space = directory.path().join("space");
        let configuration = directory.path().join("config").join("neha");
        let deployment = directory.path().join("deployment");
        std::fs::create_dir_all(&space).unwrap();
        std::fs::create_dir_all(&configuration).unwrap();
        std::fs::create_dir_all(&deployment).unwrap();
        let space = std::fs::canonicalize(&space).unwrap();
        let configuration_canon = std::fs::canonicalize(&configuration).unwrap();

        let root = LocalPluginRoot::from_space_home(space.clone(), Some(configuration));
        assert_eq!(
            root.private_roots(),
            &[space.clone(), configuration_canon.clone()],
            "the Space home comes first and the configuration directory follows"
        );

        let deployment = std::fs::canonicalize(&deployment).unwrap();
        let root = root.with_private_roots([deployment.clone(), configuration_canon.clone()]);
        assert_eq!(
            root.private_roots(),
            &[space, configuration_canon, deployment.clone()],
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
