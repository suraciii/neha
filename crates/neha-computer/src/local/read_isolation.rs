//! Which places a Local Computer lets a Bot read, and which it always refuses.
//!
//! A granted Local Computer no longer reads the whole machine. It reads the
//! system's runtime directories, a selected set of pure toolchain directories,
//! its own Workspace, and the folders its owner granted; the machine user's
//! home is not readable by default. This module owns that vocabulary so the
//! file tools and the platform sandboxes share one list.
//!
//! Two path sets are deliberately separate from the Computer's own
//! configuration roots (`system_hidden`):
//!
//! - [`ReadIsolation::protected`] are user-sensitive directories such as
//!   `~/.ssh`, cloud credentials, keyrings, and browser profiles. They are
//!   refused even inside a granted folder, never created, never probed with a
//!   marker, and never given an access-control entry.
//! - [`ReadIsolation::toolchain`] are the pure read-only runtime directories a
//!   developer's tools live in, chosen to exclude credential files.
//!
//! The lists are observed from the machine user's home, so a directory that
//! does not exist yet is still refused when it appears later: a protection
//! that depended on creation time would be one the Bot could undo by deleting
//! the directory.

use std::path::{Path, PathBuf};

/// The machine user's home directory, from the environment the daemon runs in.
///
/// A Local Computer always runs as the machine user; a machine whose environment
/// names no home cannot tell which directories are private, so it cannot serve
/// a granted Bot safely.
pub fn machine_home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let drive = std::env::var_os("HOMEDRIVE")?;
                let path = std::env::var_os("HOMEPATH")?;
                Some(PathBuf::from(drive).join(path))
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    }
}

/// The read reach of one granted Local Computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadIsolation {
    /// Whether a read allowlist applies at all.
    ///
    /// A runtime built without one (`none`) keeps the older machine-wide read
    /// reach its unit tests exercise; every daemon sets one before it serves.
    enabled: bool,
    /// The machine user's home, which a granted Bot does not read.
    home: Option<PathBuf>,
    /// System runtime directories that are readable read-only.
    system: Vec<PathBuf>,
    /// Pure toolchain directories that are readable read-only.
    toolchain: Vec<PathBuf>,
    /// User-sensitive paths refused even inside a granted folder.
    protected: Vec<PathBuf>,
}

impl ReadIsolation {
    /// The isolation for a machine user's home.
    ///
    /// Only directories that exist are recorded, and they are resolved so a
    /// symlinked home or system directory names the directory the kernel will
    /// open. Protected entries that do not exist are kept lexically: they take
    /// effect when they appear.
    #[must_use]
    pub fn for_home(home: &Path) -> Self {
        let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        // A protected store may itself be a symlink (a dotfile manager or a
        // keychain in another volume). Keep the path it is named by and the
        // directory it resolves to, so both spellings stay refused.
        let mut protected = protected_paths(&home);
        protected.extend(protected.clone().into_iter().filter_map(|path| {
            std::fs::canonicalize(&path)
                .ok()
                .filter(|resolved| resolved != &path)
        }));
        Self {
            enabled: true,
            home: Some(home.clone()),
            system: existing(system_read_roots()),
            toolchain: existing(toolchain_read_roots(&home)),
            protected,
        }
    }

    /// The isolation this process's machine user needs.
    ///
    /// `None` when the environment names no home: the caller refuses to serve
    /// rather than guess.
    #[must_use]
    pub fn detect() -> Option<Self> {
        machine_home().map(|home| Self::for_home(&home))
    }

    /// No read allowlist, for a managed workspace or a test that does not
    /// exercise the machine rules.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// The machine user's home, which a granted Bot does not read.
    #[must_use]
    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// The system directories a granted Bot reads.
    #[must_use]
    pub fn system(&self) -> &[PathBuf] {
        &self.system
    }

    /// The pure toolchain directories a granted Bot reads.
    #[must_use]
    pub fn toolchain(&self) -> &[PathBuf] {
        &self.toolchain
    }

    /// The user-sensitive paths refused even inside a granted folder.
    #[must_use]
    pub fn protected(&self) -> &[PathBuf] {
        &self.protected
    }

    /// Whether a read allowlist applies.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Whether a resolved path lies in the read-only environment a granted Bot
    /// may read without a grant.
    #[must_use]
    pub fn allows_ambient_read(&self, path: &Path) -> bool {
        self.system
            .iter()
            .chain(&self.toolchain)
            .any(|root| super::fs::path_within(path, root))
    }

    /// Whether a path is one of the user-sensitive paths a Bot never reads.
    ///
    /// The comparison is by path, so it also covers a directory that does not
    /// exist yet and one that is created after the Computer started.
    #[must_use]
    pub fn refuses(&self, path: &Path) -> bool {
        self.protected
            .iter()
            .any(|root| super::fs::path_within(path, root))
    }
}

/// The system runtime directories every granted shell may read.
///
/// The list matches what the platform sandboxes mount read-only for a Hosted or
/// granted Computer, so the file tools and the shell agree on the machine's
/// runtime environment.
fn system_read_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    let names = [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ];
    #[cfg(windows)]
    {
        names
            .iter()
            .filter_map(|name| std::env::var_os(name))
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .collect()
    }
    #[cfg(target_os = "macos")]
    let roots = [
        "/System",
        "/Library",
        "/Applications",
        "/usr",
        "/bin",
        "/sbin",
        "/etc",
        "/private/etc",
        "/private/var/db",
        "/opt",
        "/nix",
    ];
    #[cfg(not(any(windows, target_os = "macos")))]
    let roots = [
        "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt", "/nix",
    ];
    #[cfg(not(windows))]
    {
        roots.iter().map(PathBuf::from).collect()
    }
}

/// The home-relative paths a granted shell refuses, even below a grant.
///
/// These are the credential stores and browser profiles a prompt injection
/// would want: keys, cloud tokens, password managers, and session cookies. A
/// platform names only the paths it has.
#[must_use]
pub fn protected_paths(home: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    let names: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".cargo\\credentials",
        ".cargo\\credentials.toml",
        "AppData\\Local\\Microsoft\\Credentials",
        "AppData\\Local\\Microsoft\\Crypto",
        "AppData\\Local\\Microsoft\\Protect",
        "AppData\\Local\\Microsoft\\Vault",
        "AppData\\Roaming\\Microsoft\\Credentials",
        "AppData\\Roaming\\Microsoft\\Crypto",
        "AppData\\Roaming\\Microsoft\\Protect",
        "AppData\\Roaming\\gh",
        "AppData\\Roaming\\gcloud",
        "AppData\\Local\\Google\\Chrome\\User Data",
        "AppData\\Local\\Chromium\\User Data",
        "AppData\\Local\\BraveSoftware\\Brave-Browser\\User Data",
        "AppData\\Local\\Microsoft\\Edge\\User Data",
        "AppData\\Local\\Mozilla\\Firefox",
        "AppData\\Roaming\\Mozilla\\Firefox",
        "AppData\\Roaming\\1Password",
        "AppData\\Local\\1Password",
    ];
    #[cfg(target_os = "macos")]
    let names: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".config/gh",
        ".config/gcloud",
        ".azure",
        ".config/1Password",
        ".config/op",
        ".local/share/1Password",
        ".password-store",
        ".local/share/keyrings",
        ".cargo/credentials",
        ".cargo/credentials.toml",
        ".config/google-chrome",
        ".config/chromium",
        ".config/BraveSoftware",
        ".config/microsoft-edge",
        ".mozilla",
        "Library/Keychains",
        "Library/Application Support/Google/Chrome",
        "Library/Application Support/Chromium",
        "Library/Application Support/BraveSoftware",
        "Library/Application Support/Microsoft Edge",
        "Library/Application Support/Arc",
        "Library/Application Support/Firefox",
        "Library/Application Support/1Password",
        "Library/Safari",
        "Library/Cookies",
    ];
    #[cfg(not(any(windows, target_os = "macos")))]
    let names: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".kube",
        ".docker",
        ".netrc",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".config/gh",
        ".config/gcloud",
        ".azure",
        ".config/1Password",
        ".config/op",
        ".local/share/1Password",
        ".password-store",
        ".local/share/keyrings",
        ".cargo/credentials",
        ".cargo/credentials.toml",
        ".config/google-chrome",
        ".config/chromium",
        ".config/BraveSoftware",
        ".config/microsoft-edge",
        ".config/Bitwarden",
        ".mozilla",
        "snap/firefox/common/.mozilla",
    ];
    names
        .iter()
        .map(|name| home.join(name.replace('\\', "/")))
        .collect()
}

/// The pure read-only toolchain directories a developer's shells run from.
///
/// Each entry names the directory that holds installed runtimes, not the
/// command that manages them: the crate registry, the cargo credentials, and
/// every other mixed-purpose directory stay outside the allowlist.
#[must_use]
pub fn toolchain_read_roots(home: &Path) -> Vec<PathBuf> {
    let names = [
        ".rustup/toolchains",
        ".cargo/bin",
        ".nvm/versions",
        ".pyenv/versions",
        ".local/bin",
        ".local/share/uv",
        ".local/share/pnpm",
        "go/bin",
        ".asdf/installs",
        ".mise/installs",
        ".deno/bin",
        ".bun/bin",
    ];
    names.iter().map(|name| home.join(name)).collect()
}

/// Keeps only the directories that exist in this environment.
fn existing(roots: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut kept = Vec::new();
    for root in roots {
        let resolved = std::fs::canonicalize(&root).unwrap_or(root);
        if resolved.is_dir() && seen.insert(resolved.clone()) {
            kept.push(resolved);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        // `/var` is a symlink to `/private/var` on macOS: the tests judge the
        // paths the isolation resolves, so they use the canonical spelling.
        let home = std::fs::canonicalize(&home).unwrap();
        (fixture, home)
    }

    #[test]
    fn protected_paths_refuse_the_households_credentials() {
        let (_fixture, home) = fixture();
        let isolation = ReadIsolation::for_home(&home);
        for name in [
            ".ssh/id_ed25519",
            ".aws/credentials",
            ".gnupg/private-keys-v1.d",
        ] {
            assert!(
                isolation.refuses(&home.join(name)),
                "{name} is not protected"
            );
        }
        assert!(isolation.refuses(&home.join(".ssh/nested/deeper")));
    }

    #[test]
    fn protected_paths_apply_to_a_directory_that_does_not_exist_yet() {
        let (_fixture, home) = fixture();
        let isolation = ReadIsolation::for_home(&home);
        let created_later = home.join(".ssh");
        assert!(!created_later.exists());
        assert!(isolation.refuses(&created_later.join("id_ed25519")));
    }

    #[test]
    fn home_itself_is_not_an_ambient_read_root() {
        let (_fixture, home) = fixture();
        let isolation = ReadIsolation::for_home(&home);
        assert!(!isolation.allows_ambient_read(&home.join("notes.txt")));
        assert!(!isolation.refuses(&home.join("notes.txt")));
    }

    #[test]
    fn toolchain_roots_are_readable_and_exclude_their_credential_files() {
        let (_fixture, home) = fixture();
        std::fs::create_dir_all(home.join(".cargo/bin")).unwrap();
        let isolation = ReadIsolation::for_home(&home);
        assert!(isolation.allows_ambient_read(&home.join(".cargo/bin/cargo")));
        // `~/.cargo` itself is not a toolchain root, so the registry and the
        // credentials beside `bin/` stay outside the allowlist.
        assert!(!isolation.allows_ambient_read(&home.join(".cargo/registry")));
        assert!(isolation.refuses(&home.join(".cargo/credentials.toml")));
    }

    #[test]
    fn a_missing_toolchain_root_grants_nothing() {
        let (_fixture, home) = fixture();
        let isolation = ReadIsolation::for_home(&home);
        assert!(!isolation.allows_ambient_read(&home.join(".rustup/toolchains/stable/bin/rustc")));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_protected_store_stays_refused_at_its_target() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        let real = fixture.path().join("real-keys");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        symlink(&real, home.join(".ssh")).unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let real = std::fs::canonicalize(&real).unwrap();
        let isolation = ReadIsolation::for_home(&home);
        assert!(isolation.refuses(&real.join("id_ed25519")));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_toolchain_root_is_resolved_before_it_is_allowed() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        let real = fixture.path().join("real-toolchains");
        std::fs::create_dir_all(home.join(".rustup")).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        symlink(&real, home.join(".rustup/toolchains")).unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let real = std::fs::canonicalize(&real).unwrap();
        let isolation = ReadIsolation::for_home(&home);
        assert!(isolation.allows_ambient_read(&real.join("stable/bin/rustc")));
        assert!(!isolation.allows_ambient_read(&home.join(".rustup/registry")));
    }
}
