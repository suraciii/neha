//! Reading install sources into package file maps.
//!
//! This module owns source parsing, authorization, archive fetching, directory
//! walks, archive extraction, and the limits those readers enforce. Package
//! interpretation and validation stay in the sibling `validate` module.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt as _;
use sha2::{Digest, Sha256};

use crate::net::{apply_outbound_policy, endpoint_is_allowed, find_policy_error, url_is_loopback};
use crate::plugins::PluginError;

/// The most regular files one package carries.
pub const MAX_PACKAGE_FILES: usize = 200;
/// The most entries one package tree may hold: every file, directory, symlink,
/// and skipped entry counts toward it.
pub const MAX_PACKAGE_ENTRIES: usize = 1024;
/// The most bytes one file in a package carries.
pub const MAX_PACKAGE_FILE_BYTES: u64 = 256 * 1024;
/// The most bytes one package carries.
pub const MAX_PACKAGE_BYTES: u64 = 4 * 1024 * 1024;
/// The most bytes one monorepo archive stream may expand to when a package is
/// read from a `#subdir`.
const MAX_MONOREPO_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;
/// The most entries one monorepo archive may hold when a package is read from
/// a `#subdir`.
const MAX_MONOREPO_ENTRIES: usize = 10_000;
/// The most redirects one archive fetch follows.
const MAX_REDIRECTS: usize = 3;
/// How long one archive fetch may take to connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one archive fetch may take in total.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The characters a commit object id holds: git's SHA-1 and SHA-256 hex.
const COMMIT_LENGTHS: [usize; 2] = [40, 64];

/// One install source: a repository pinned to a commit, or a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A repository read at one commit.
    Repository {
        /// The repository URL, without a trailing slash.
        url: String,
        /// The commit the package is read at.
        commit: String,
        /// The package directory inside the repository, when the source names
        /// one with `#<subdir>`. `None` reads the package at the repository
        /// root.
        subdir: Option<String>,
    },
    /// A directory that already holds the package.
    Directory {
        /// The plugin root.
        path: PathBuf,
    },
}

/// Parses one install source.
///
/// A repository source is `<url>@<commit>[#<subdir>]`: the URL is an absolute
/// `https://` (or `http://`) address with no user information, query string,
/// or fragment, and the commit is a git object id — 40 lowercase hexadecimal
/// characters (SHA-1) or 64 (SHA-256). A branch or tag name is not a commit,
/// and is refused: what the record pins is a commit, so what the package holds
/// cannot change under it. `#<subdir>` optionally names the package directory
/// inside the repository: a non-empty relative path of components of ASCII
/// letters, digits, `.`, `_`, and `-`, with no empty, `.`, or `..` component,
/// no backslash, and no second `#`; components may repeat. Anything else that
/// holds no `://` is a directory path, read as it is written.
///
/// # Errors
///
/// Returns [`PluginError::InvalidSource`] when the text names neither, or when
/// the repository URL or the commit does not meet those rules.
pub fn parse_source(raw: &str) -> Result<Source, PluginError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(PluginError::InvalidSource(
            "a source is not empty".to_owned(),
        ));
    }
    if !raw.contains("://") {
        return Ok(Source::Directory {
            path: PathBuf::from(raw),
        });
    }

    if raw.chars().any(char::is_whitespace) {
        return Err(PluginError::InvalidSource(
            "a source holds no whitespace".to_owned(),
        ));
    }
    // A source may name the package directory inside the repository with one
    // `#<subdir>`. The subdirectory is read before the commit, so a second `#`
    // is refused rather than kept as part of the path.
    let (repository, subdir) = match raw.split_once('#') {
        Some((repository, subdir)) => {
            if subdir.contains('#') {
                return Err(PluginError::InvalidSource(
                    "a repository source names one `#` and one subdirectory".to_owned(),
                ));
            }
            require_valid_subdir(subdir)?;
            (repository, Some(subdir.to_owned()))
        }
        None => (raw, None),
    };
    let Some((url, commit)) = repository.rsplit_once('@') else {
        return Err(PluginError::InvalidSource(
            "a repository source is <url>@<commit>, and names a commit".to_owned(),
        ));
    };
    if url.is_empty() || commit.is_empty() {
        return Err(PluginError::InvalidSource(
            "a repository source is <url>@<commit>, and names both".to_owned(),
        ));
    }
    if !valid_commit(commit) {
        return Err(PluginError::InvalidSource(
            "a repository source names a commit object id: 40 or 64 lowercase hexadecimal \
             characters"
                .to_owned(),
        ));
    }
    let url = url.trim_end_matches('/');
    let address = reqwest::Url::parse(url).ok().filter(|address| {
        address.fragment().is_none() && address.query().is_none() && is_absolute_address(address)
    });
    let Some(address) = address else {
        return Err(PluginError::InvalidSource(
            "a repository URL is an absolute https:// or http:// address with no credentials, \
             query, or fragment"
                .to_owned(),
        ));
    };

    Ok(Source::Repository {
        url: address.to_string().trim_end_matches('/').to_owned(),
        commit: commit.to_owned(),
        subdir,
    })
}

/// Whether the text is a git commit object id: a SHA-1 or SHA-256 in hex.
fn valid_commit(commit: &str) -> bool {
    COMMIT_LENGTHS.contains(&commit.len())
        && commit
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Whether the text names a package directory inside a repository safely.
///
/// A subdirectory is a non-empty relative path of `/`-separated components of
/// ASCII letters, digits, `.`, `_`, and `-`; no component may be empty, `.`,
/// or `..`, while a component may repeat, so `plugins/github/github` names a
/// package. A backslash, whitespace, control character, or a leading separator
/// is refused.
fn valid_subdir(subdir: &str) -> bool {
    if subdir.is_empty() || subdir.contains('\\') {
        return false;
    }
    for part in subdir.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return false;
        }
    }

    true
}

/// Refuses a repository subdirectory that is not a safe relative path.
fn require_valid_subdir(subdir: &str) -> Result<(), PluginError> {
    if valid_subdir(subdir) {
        return Ok(());
    }

    Err(PluginError::InvalidSource(
        "a repository subdirectory is a non-empty relative path of letters, digits, `.`, `_`, \
         or `-` components, with no empty, `.`, or `..` component, and no backslash"
            .to_owned(),
    ))
}

/// Whether the address is an absolute http(s) address with no credentials.
fn is_absolute_address(address: &reqwest::Url) -> bool {
    matches!(address.scheme(), "http" | "https")
        && address.has_host()
        && address.username().is_empty()
        && address.password().is_none()
}

/// Returns whether the Admin allows a package to be installed from a source.
///
/// A directory source must resolve — after symlinks and `.`/`..` components —
/// to one of the allowed directories or to a path below one. A missing allowed
/// entry is skipped and the other entries may still match. A repository source
/// must share scheme, host, and port with an allowed URL, and name a path at or
/// below that URL's path on a path-component boundary; a trailing `/` names the
/// same prefix. Both sides reject user information, query strings, and
/// fragments.
///
/// # Errors
///
/// Returns [`PluginError::NotAllowed`] when no allowed entry covers the source,
/// and [`PluginError::Read`] when a directory source cannot be resolved.
pub fn authorize_source(source: &Source, allowed: &[String]) -> Result<(), PluginError> {
    match source {
        Source::Directory { path } => {
            let prefixes = allowed_directory_prefixes(allowed);
            if prefixes.is_empty() {
                return Err(PluginError::NotAllowed(
                    "a directory source must be an allowed directory or a path below one"
                        .to_owned(),
                ));
            }
            let resolved = resolve_directory(path)?;
            authorize_resolved_directory(&resolved, &prefixes)
        }
        Source::Repository { url, .. } => {
            let address = parse_repository_url(url).ok_or_else(|| {
                PluginError::NotAllowed(
                    "a repository source is an absolute https address, or http on a loopback \
                     address, with no user information, query, or fragment"
                        .to_owned(),
                )
            })?;
            if allowed
                .iter()
                .filter_map(|entry| parse_repository_url(entry))
                .any(|prefix| names_source_below(&address, &prefix))
            {
                Ok(())
            } else {
                Err(PluginError::NotAllowed(
                    "a repository source must be at or below an allowed URL".to_owned(),
                ))
            }
        }
    }
}

/// Resolves a directory source to the path of the filesystem object it names.
fn resolve_directory(path: &Path) -> Result<PathBuf, PluginError> {
    path.canonicalize()
        .map_err(|error| PluginError::Read(format!("{}: {error}", path.display())))
}

/// Returns the canonicalized directory prefixes from `allowed`.
///
/// Resolving the configured prefixes before touching a caller's `path` ensures
/// that when no local directory sources are configured (for example on a
/// Hosted or Cluster deployment), an untrusted caller cannot distinguish
/// existing container paths from nonexistent ones via `canonicalize` errors.
fn allowed_directory_prefixes(allowed: &[String]) -> Vec<PathBuf> {
    allowed
        .iter()
        .filter(|entry| !entry.contains("://"))
        .filter_map(|entry| Path::new(entry).canonicalize().ok())
        .collect()
}

/// Returns whether an already resolved directory is allowed by `prefixes`.
fn authorize_resolved_directory(resolved: &Path, prefixes: &[PathBuf]) -> Result<(), PluginError> {
    let matched = prefixes
        .iter()
        .any(|prefix| resolved == prefix || resolved.starts_with(prefix));
    if matched {
        Ok(())
    } else {
        Err(PluginError::NotAllowed(
            "a directory source must be an allowed directory or a path below one".to_owned(),
        ))
    }
}

/// Returns the tarball address a repository source names.
///
/// # Errors
///
/// Returns [`PluginError::NotFetched`] for a directory source, and
/// [`PluginError::InvalidSource`] or [`PluginError::Fetch`] when the source's
/// URL or commit is not one this module fetches.
pub fn repository_archive_url(source: &Source) -> Result<reqwest::Url, PluginError> {
    let Source::Repository { url, commit, .. } = source else {
        return Err(PluginError::NotFetched);
    };
    if !valid_commit(commit) {
        return Err(PluginError::InvalidSource(
            "a repository source names a commit object id: 40 or 64 lowercase hexadecimal \
             characters"
                .to_owned(),
        ));
    }
    let mut address = reqwest::Url::parse(url.trim_end_matches('/')).map_err(|_| {
        PluginError::Fetch("the package archive address could not be built".to_owned())
    })?;
    // The archive path is built from the URL's parsed segments, never by
    // appending text to a serialized URL: a query, a fragment, or a path
    // segment a serialization would place elsewhere cannot move the commit out
    // of the archive path's last segment.
    let mut path = address.path().trim_end_matches('/').to_owned();
    path.push_str("/archive/");
    path.push_str(commit);
    path.push_str(".tar.gz");
    address.set_path(&path);
    address.set_query(None);
    address.set_fragment(None);

    Ok(address)
}

/// Fetches the tarball a repository source names.
///
/// The source, the archive address, and every redirect on the way must be an
/// address the Admin allows (see [`authorize_source`]) and one the Space
/// fetches from — HTTPS anywhere, or HTTP on a loopback address, with no user
/// information, query string, or fragment. Every address the request reaches
/// is also checked against the deployment's [`crate::SecurityPolicy`]: a private or
/// loopback destination is refused where the policy admits only public
/// addresses, the configured outbound proxy is honoured, ambient proxy
/// environment variables never apply, and DNS answers are filtered as the
/// policy demands. At most three redirects are followed, and a non-2xx answer
/// or a body past [`MAX_PACKAGE_BYTES`] refuses the fetch. A
/// [`Source::Directory`] is not fetched; [`read_authorized_directory`] is the
/// caller's path for it.
///
/// # Errors
///
/// Returns [`PluginError::NotFetched`] for a directory source,
/// [`PluginError::NotAllowed`] for a source or redirect the Admin does not
/// allow, and [`PluginError::Fetch`] or [`PluginError::TooLarge`] for a fetch
/// the Space refuses, including an address the deployment's outbound policy
/// does not admit.
pub async fn fetch_archive(
    source: &Source,
    allowed: &[String],
    security: &crate::SecurityPolicy,
) -> Result<Vec<u8>, PluginError> {
    fetch_archive_within(source, allowed, security, REQUEST_TIMEOUT).await
}

/// Fetches one archive with a caller-chosen total timeout.
async fn fetch_archive_within(
    source: &Source,
    allowed: &[String],
    security: &crate::SecurityPolicy,
    timeout: Duration,
) -> Result<Vec<u8>, PluginError> {
    let Source::Repository { .. } = source else {
        return Err(PluginError::NotFetched);
    };
    // The source the Admin allowed is checked before an address is built, so a
    // refused source costs no network request.
    authorize_source(source, allowed)?;
    let builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        // A fetch is one answer from one server; a slow server cannot hold the
        // install open past this.
        .timeout(timeout)
        // Ambient proxy environment variables never steer a tenant fetch: only
        // the deployment's configured outbound proxy may, and it is applied
        // below.
        .no_proxy()
        // Every redirect is checked against the address rule here, so the
        // client itself never follows one.
        .redirect(reqwest::redirect::Policy::none());
    let client = apply_outbound_policy(builder, security, false)
        .and_then(reqwest::ClientBuilder::build)
        .map_err(|_| {
            PluginError::Fetch("the package archive fetch client could not be built".to_owned())
        })?;
    let mut address = repository_archive_url(source)?;
    let mut redirects = 0_usize;
    loop {
        authorize_address(&address, allowed)?;
        require_addressable(&address)?;
        require_policy_allowed(&address, security)?;
        let response = client.get(address.clone()).send().await.map_err(|error| {
            if find_policy_error(&error).is_some() {
                PluginError::Fetch(
                    "the package archive names an address the Space will not reach".to_owned(),
                )
            } else {
                fetch_error(error)
            }
        })?;
        if response.status().is_success() {
            return read_body(response).await;
        }
        let Some(location) = redirect(&response) else {
            return Err(PluginError::Fetch(format!(
                "the package archive answered {}",
                response.status()
            )));
        };
        redirects = redirects.saturating_add(1);
        if redirects > MAX_REDIRECTS {
            return Err(PluginError::Fetch(format!(
                "the package archive redirected more than {MAX_REDIRECTS} times"
            )));
        }
        // The redirect is checked before it is followed: the initial address
        // and every `Location` answer the same rule, including the deployment
        // outbound policy.
        let next = response.url().join(location).map_err(|_| {
            PluginError::Fetch("a package archive redirect is not a URL".to_owned())
        })?;
        authorize_address(&next, allowed)?;
        require_addressable(&next)?;
        require_policy_allowed(&next, security)?;
        address = next;
    }
}

/// Refuses an archive address the deployment's outbound policy does not reach.
///
/// `reqwest` connects IP literals without calling its DNS resolver, so the
/// literal check happens here before the request; the resolver installed by
/// [`apply_outbound_policy`] applies the same policy to a host name's answers.
fn require_policy_allowed(
    address: &reqwest::Url,
    security: &crate::SecurityPolicy,
) -> Result<(), PluginError> {
    if endpoint_is_allowed(security, address.host_str().unwrap_or_default(), false) {
        return Ok(());
    }

    Err(PluginError::Fetch(
        "the package archive names an address the Space will not reach".to_owned(),
    ))
}

/// Returns whether one archive address is at or below an allowed URL.
fn authorize_address(address: &reqwest::Url, allowed: &[String]) -> Result<(), PluginError> {
    if allowed
        .iter()
        .filter_map(|entry| parse_repository_url(entry))
        .any(|prefix| names_source_below(address, &prefix))
    {
        Ok(())
    } else {
        Err(PluginError::NotAllowed(
            "a package archive must be at or below an allowed URL".to_owned(),
        ))
    }
}

/// Parses one allowed repository URL, when it is one this Space reads.
fn parse_repository_url(text: &str) -> Option<reqwest::Url> {
    let address = reqwest::Url::parse(text.trim_end_matches('/')).ok()?;
    (is_absolute_address(&address) && addressable(&address)).then_some(address)
}

/// Whether the address names a path at or below the prefix's path.
///
/// The comparison is on a path-component boundary: `/acme` covers
/// `/acme/reports`, not `/acmex`.
fn names_source_below(address: &reqwest::Url, prefix: &reqwest::Url) -> bool {
    address.scheme() == prefix.scheme()
        && address.host_str() == prefix.host_str()
        && address.port_or_known_default() == prefix.port_or_known_default()
        && path_at_or_below(address.path(), prefix.path())
}

/// Whether one URL path names the prefix path or a path below it.
fn path_at_or_below(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return true;
    }

    path == prefix
        || (path.len() > prefix.len()
            && path.starts_with(prefix)
            && path.as_bytes()[prefix.len()] == b'/')
}

/// Reads a directory the Space is allowed to install from into a package file
/// map.
///
/// The source is authorized first: its canonical root must be one of `allowed`
/// or below one. On Linux the authorized root is then opened once as a
/// directory — without following a final symbolic link, and without waiting on
/// one — and walked through its own descriptor: every child is opened relative
/// to the parent's descriptor (`/proc/self/fd`) with `O_NOFOLLOW`, with
/// `O_DIRECTORY` for a directory, and with `O_NONBLOCK`, so the bytes that are
/// read are the bytes the authorization decided about and a FIFO is refused
/// rather than waited on. On every other platform, macOS among them, a
/// directory source is refused with [`PluginError::Read`] before anything is
/// opened: a package directory is supported only on Linux, and a repository
/// source installs the same package.
///
/// The map holds one entry per regular file, keyed by its path relative to
/// `path`, with `/` separators on every platform. A symlink or another entry
/// that is not a regular file is reported in `skipped` and not followed. One
/// package carries at most [`MAX_PACKAGE_FILES`] regular files and
/// [`MAX_PACKAGE_ENTRIES`] entries: directories, symlinks, and skipped entries
/// count as entries, so a tree of empty entries is bounded too. A file is
/// opened once, its opened size checked before any byte is read, and read
/// through a bounded reader, so a file cannot cost more than
/// [`MAX_PACKAGE_FILE_BYTES`]. The same limits [`fetch_archive`] applies apply
/// here.
///
/// # Errors
///
/// Returns [`PluginError::NotAllowed`] when the directory is not one the Admin
/// allows, [`PluginError::Read`] when the directory or one of its files cannot
/// be read or the platform does not support a directory source,
/// [`PluginError::Escape`] for a path that resolves outside the root, and
/// [`PluginError::TooLarge`] past a limit.
pub fn read_authorized_directory(
    path: &Path,
    allowed: &[String],
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let prefixes = allowed_directory_prefixes(allowed);
    if prefixes.is_empty() {
        return Err(PluginError::NotAllowed(
            "a directory source must be an allowed directory or a path below one".to_owned(),
        ));
    }
    let root = resolve_directory(path)?;
    authorize_resolved_directory(&root, &prefixes)?;

    read_resolved_root(&root, skipped)
}

/// Reads a directory whose containment the caller established itself.
///
/// This reader is for tests and exists only there: it is not the install path,
/// and a build that installs from a source does not compile it. A caller that
/// installs from a source must call [`read_authorized_directory`] instead, so
/// the bytes that are read are the bytes the authorization decided about. Its
/// portable walk canonicalizes each candidate and refuses one that leaves the
/// root or is a symlink; it binds nothing to an opened descriptor, so a caller
/// that has not established containment itself cannot rely on it.
///
/// The map, the entries reported in `skipped`, and the limits are those of
/// [`read_authorized_directory`].
///
/// # Errors
///
/// Returns [`PluginError::Read`] when the directory or one of its files cannot
/// be read, [`PluginError::Escape`] for a path that resolves outside the root,
/// and [`PluginError::TooLarge`] past a limit.
#[cfg(any(test, feature = "test-support"))]
pub fn read_directory(
    path: &Path,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let root = resolve_directory(path)?;

    read_portable_root(&root, skipped)
}

/// Reads an installed package from a legacy directory an earlier build published.
///
/// The root is a legacy `<home>/plugins/<name>@<digest>`, pinned by the digest
/// the record keeps, so the caller established containment when that build
/// published the bytes: this reader does not consult the install allow list. On
/// Linux it walks the tree through opened descriptors like the install path;
/// elsewhere it canonicalizes each candidate and refuses one that leaves the
/// root or is a symlink. The map, the entries reported in `skipped`, and the
/// limits are those of [`read_authorized_directory`].
///
/// # Errors
///
/// Returns [`PluginError::Read`] when the directory or one of its files cannot
/// be read, and [`PluginError::Escape`] or [`PluginError::TooLarge`] when the
/// published tree no longer meets the install limits.
pub fn read_installed_package(
    root: &Path,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    #[cfg(target_os = "linux")]
    {
        read_resolved_root(root, skipped)
    }
    #[cfg(not(target_os = "linux"))]
    {
        read_portable_root(root, skipped)
    }
}

/// One directory level of the descriptor walk.
#[cfg(target_os = "linux")]
struct Level {
    /// The opened directory this level reads.
    directory: std::fs::File,
    /// The level's path relative to the package root.
    prefix: String,
    /// Its entries, by name, read when the level was opened.
    names: std::vec::IntoIter<std::ffi::OsString>,
}

/// Reads one canonical package root, binding every level to an opened
/// directory descriptor.
///
/// The root is opened once. Every child is opened relative to its parent's
/// descriptor with `O_NOFOLLOW` (and `O_DIRECTORY` for a directory), so no
/// component is resolved by a pathname that could be replaced after the
/// authorization check.
#[cfg(target_os = "linux")]
fn read_resolved_root(
    root: &Path,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let root_directory = open_root_directory(root)?;
    let root_names = list_names(
        &root_directory,
        &root.display().to_string(),
        MAX_PACKAGE_ENTRIES,
    )?;
    let mut levels = vec![Level {
        directory: root_directory,
        prefix: String::new(),
        names: root_names.into_iter(),
    }];
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0_u64;
    let mut entries = 0_usize;
    let mut regular_files = 0_usize;
    // A stack rather than recursion: the depth of a directory tree the caller
    // points at is not this module's to spend its own stack on, and a level's
    // descriptor closes as soon as its last entry is read.
    while let Some(level) = levels.last_mut() {
        let Some(name) = level.names.next() else {
            levels.pop();
            continue;
        };
        let relative = child_relative(&level.prefix, &name)?;
        count_entry(&mut entries)?;
        // The metadata is read through the parent's descriptor with its final
        // component not followed, so a symlink is seen here before anything
        // would follow it.
        let kind = entry_metadata(&level.directory, &name, &relative)?.file_type();
        if kind.is_symlink() {
            skipped.push(format!("{relative}: a symbolic link, skipped"));
            continue;
        }
        if kind.is_dir() {
            let directory = open_child_directory(&level.directory, &name, &relative)?;
            let names = list_names(
                &directory,
                &relative,
                MAX_PACKAGE_ENTRIES.saturating_sub(entries),
            )?;
            levels.push(Level {
                directory,
                prefix: relative,
                names: names.into_iter(),
            });
            continue;
        }
        if !kind.is_file() {
            skipped.push(format!(
                "{relative}: a package entry is not a regular file, skipped"
            ));
            continue;
        }
        let file = open_child_file(&level.directory, &name, &relative)?;
        let Some(bytes) = read_regular_file(file, &relative, total)? else {
            // What was opened is no longer a regular file: the entry changed
            // between its metadata check and its open, and is not package data.
            skipped.push(format!(
                "{relative}: a package entry changed while it was read, skipped"
            ));
            continue;
        };
        count_regular_file(&mut regular_files)?;
        insert(&mut files, &mut total, relative, bytes)?;
    }

    Ok(files)
}

/// Returns the path that names an opened descriptor.
///
/// `/proc/self/fd` names an opened descriptor under a path that resolves
/// through the descriptor itself, so a child opened through that path is opened
/// relative to the object its parent descriptor holds rather than by a
/// pathname lookup that a rename could redirect. The same path read back with
/// `read_link` names the path of the object the descriptor holds, which is how
/// the opened root is checked against the object the authorization resolved.
/// That readback is what a directory source needs, and it is why one is
/// supported on Linux only.
#[cfg(target_os = "linux")]
fn descriptor_path(directory: &std::fs::File) -> PathBuf {
    use std::os::fd::AsRawFd as _;

    let descriptor = directory.as_raw_fd();
    PathBuf::from(format!("/proc/self/fd/{descriptor}"))
}

/// Opens the package root once and checks it is the resolved directory.
///
/// The open itself enforces the type: `O_DIRECTORY` refuses anything that is
/// not a directory, `O_NOFOLLOW` refuses a symbolic link swapped in for the
/// final component, and `O_NONBLOCK` means a FIFO is refused instead of being
/// waited on. The opened descriptor is then checked to name the directory the
/// authorization resolved, so a root renamed between that check and this open
/// is refused too.
#[cfg(target_os = "linux")]
fn open_root_directory(root: &Path) -> Result<std::fs::File, PluginError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    let shown = root.display();
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root)
        .map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
    // The flag already refuses a non-directory; the opened handle is checked
    // too, so the type is decided from the object that was opened, not a path.
    let metadata = directory
        .metadata()
        .map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
    if !metadata.is_dir() {
        return Err(PluginError::Read(format!("{shown} is not a directory")));
    }
    // The descriptor names the object the authorization resolved: a root path
    // swapped after that check opens a different object, which is refused.
    // A descriptor path answers the opened object's current path, so a root
    // renamed between the check and the open is refused too.
    let opened = std::fs::read_link(descriptor_path(&directory))
        .and_then(|path| path.canonicalize())
        .map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
    if opened != root {
        return Err(PluginError::Read(format!(
            "{shown} changed while it was opened"
        )));
    }

    Ok(directory)
}

/// Reads one opened directory's entry names, without following any entry.
///
/// At most `remaining` names are returned: a directory with more entries than
/// a package may still hold is refused before every one is held in memory.
#[cfg(target_os = "linux")]
fn list_names(
    directory: &std::fs::File,
    shown: &str,
    remaining: usize,
) -> Result<Vec<std::ffi::OsString>, PluginError> {
    let listing = std::fs::read_dir(descriptor_path(directory))
        .map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
    let mut names = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|error| PluginError::Read(format!("{shown}: {error}")))?;
        names.push(entry.file_name());
        if names.len() > remaining {
            return Err(PluginError::TooLarge(format!(
                "a package carries more than {MAX_PACKAGE_ENTRIES} entries"
            )));
        }
    }
    // Sorted, so a package reports its skipped entries in one order.
    names.sort();

    Ok(names)
}

/// Reads one child's metadata without following it.
#[cfg(target_os = "linux")]
fn entry_metadata(
    directory: &std::fs::File,
    name: &std::ffi::OsStr,
    relative: &str,
) -> Result<std::fs::Metadata, PluginError> {
    std::fs::symlink_metadata(descriptor_path(directory).join(name))
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))
}

/// Opens one child of an opened directory as a file, never following a link.
#[cfg(target_os = "linux")]
fn open_child_file(
    directory: &std::fs::File,
    name: &std::ffi::OsStr,
    relative: &str,
) -> Result<std::fs::File, PluginError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    std::fs::OpenOptions::new()
        .read(true)
        // The child is opened relative to the parent's descriptor, and
        // `O_NOFOLLOW` refuses a symlink swapped in after the metadata check.
        // `O_NONBLOCK` refuses to wait on a FIFO swapped in the same way; the
        // opened handle's metadata is checked before a byte is read.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(descriptor_path(directory).join(name))
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))
}

/// Opens one child directory of an opened directory, never following a link.
#[cfg(target_os = "linux")]
fn open_child_directory(
    directory: &std::fs::File,
    name: &std::ffi::OsStr,
    relative: &str,
) -> Result<std::fs::File, PluginError> {
    use std::os::unix::fs::OpenOptionsExt as _;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(descriptor_path(directory).join(name))
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))
}

/// Refuses a directory source on every platform that is not Linux.
///
/// The install path never falls back to canonicalizing each candidate and then
/// opening it by pathname: that window between the containment check and the
/// open is exactly what a directory source off Linux would leave open, and a
/// package archive has no such window. Nothing is opened here; a repository
/// source installs the same package.
#[cfg(not(target_os = "linux"))]
fn read_resolved_root(
    _root: &Path,
    _skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    Err(PluginError::Read(
        "a package directory is supported only on Linux: use a repository source instead"
            .to_owned(),
    ))
}

/// Reads one canonical package root by pathname.
///
/// This is the portable walk, not the install path: a caller that installs from
/// a source must use [`read_authorized_directory`] instead, because it has not
/// established containment. Each candidate is canonicalized before it is opened
/// and refused when it leaves the root or is a symlink; that narrows the window
/// between the check and the open but cannot eliminate it. It is used on
/// platforms without the descriptor walk, for a root the Space published itself,
/// and by tests.
#[cfg(any(test, feature = "test-support", not(target_os = "linux")))]
fn read_portable_root(
    root: &Path,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    if !root.is_dir() {
        return Err(PluginError::Read(format!(
            "{} is not a directory",
            root.display()
        )));
    }
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0_u64;
    let mut entries = 0_usize;
    let mut regular_files = 0_usize;
    // A stack rather than recursion: the depth of a directory tree the caller
    // points at is not this module's to spend its own stack on.
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let listing = std::fs::read_dir(&directory)
            .map_err(|error| PluginError::Read(format!("{}: {error}", directory.display())))?;
        for entry in listing {
            let entry = entry
                .map_err(|error| PluginError::Read(format!("{}: {error}", directory.display())))?;
            let raw = entry.path();
            let relative = relative_path(root, &raw)?;
            count_entry(&mut entries)?;
            let kind = entry
                .file_type()
                .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
            // `file_type` reads the link itself, so a symlink is seen here
            // before anything follows it.
            if kind.is_symlink() {
                skipped.push(format!("{relative}: a symbolic link, skipped"));
                continue;
            }
            if kind.is_dir() {
                ensure_within(root, &raw, &relative)?;
                directories.push(raw);
                continue;
            }
            if !kind.is_file() {
                skipped.push(format!(
                    "{relative}: a package entry is not a regular file, skipped"
                ));
                continue;
            }
            ensure_within(root, &raw, &relative)?;
            let file = std::fs::File::open(&raw)
                .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
            let Some(bytes) = read_regular_file(file, &relative, total)? else {
                skipped.push(format!(
                    "{relative}: a package entry changed while it was read, skipped"
                ));
                continue;
            };
            count_regular_file(&mut regular_files)?;
            insert(&mut files, &mut total, relative, bytes)?;
        }
    }

    Ok(files)
}

/// Joins one directory entry name to its level's package-relative path.
#[cfg(target_os = "linux")]
fn child_relative(prefix: &str, name: &std::ffi::OsStr) -> Result<String, PluginError> {
    let Some(name) = name.to_str() else {
        return Err(PluginError::Read("a package path is not text".to_owned()));
    };

    Ok(if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    })
}

/// Counts one walked entry toward [`MAX_PACKAGE_ENTRIES`].
fn count_entry(entries: &mut usize) -> Result<(), PluginError> {
    *entries = entries.saturating_add(1);
    if *entries > MAX_PACKAGE_ENTRIES {
        return Err(PluginError::TooLarge(format!(
            "a package carries more than {MAX_PACKAGE_ENTRIES} entries"
        )));
    }

    Ok(())
}

/// Counts one read regular file toward [`MAX_PACKAGE_FILES`].
fn count_regular_file(files: &mut usize) -> Result<(), PluginError> {
    *files = files.saturating_add(1);
    if *files > MAX_PACKAGE_FILES {
        return Err(PluginError::TooLarge(format!(
            "a package carries more than {MAX_PACKAGE_FILES} files"
        )));
    }

    Ok(())
}

/// Reads one opened file, whose opened metadata must be a regular file.
///
/// The size is checked on the opened handle before any byte is read, so an
/// oversized file is refused without being read whole, and the bytes are read
/// through a bounded reader from the same handle. `None` answers a handle that
/// is not a regular file: the entry changed between its metadata check and its
/// open, and what was opened is not package data.
fn read_regular_file(
    file: std::fs::File,
    relative: &str,
    total: u64,
) -> Result<Option<Vec<u8>>, PluginError> {
    let metadata = file
        .metadata()
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let size = metadata.len();
    if size > MAX_PACKAGE_FILE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "the package file `{relative}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
        )));
    }
    // Total bytes are counted before the bytes are read, so a package over its
    // budget is refused without being read whole.
    if total.saturating_add(size) > MAX_PACKAGE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "a package is more than {MAX_PACKAGE_BYTES} bytes"
        )));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    (&file)
        .take(MAX_PACKAGE_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
    if bytes.len() as u64 > MAX_PACKAGE_FILE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "the package file `{relative}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
        )));
    }

    Ok(Some(bytes))
}

/// Returns one path relative to the package root, with `/` separators.
#[cfg(any(test, feature = "test-support", not(target_os = "linux")))]
fn relative_path(root: &Path, path: &Path) -> Result<String, PluginError> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| PluginError::Escape(format!("{} leaves the plugin root", path.display())))?;
    let mut parts = Vec::new();
    for component in relative.components() {
        let Some(part) = component.as_os_str().to_str() else {
            return Err(PluginError::Read("a package path is not text".to_owned()));
        };
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(PluginError::Escape(
            "a package entry names no file".to_owned(),
        ));
    }

    Ok(parts.join("/"))
}

/// Refuses one path that resolves outside the package root.
#[cfg(any(test, feature = "test-support", not(target_os = "linux")))]
fn ensure_within(root: &Path, path: &Path, relative: &str) -> Result<(), PluginError> {
    let resolved = path
        .canonicalize()
        .map_err(|error| PluginError::Read(format!("{relative}: {error}")))?;
    if !resolved.starts_with(root) {
        return Err(PluginError::Escape(format!(
            "{relative} leaves the plugin root"
        )));
    }

    Ok(())
}

/// Unpacks a `.tar.gz` into a package file map.
///
/// Regular files are read and counted toward [`MAX_PACKAGE_FILES`]; every
/// entry — a file, a directory, a symlink, a hard link, or a header-only
/// entry — is counted toward [`MAX_PACKAGE_ENTRIES`], and an entry that is not
/// a regular file is reported in `skipped`, because what it names is not
/// package data. The gzip stream is read through a cap of [`MAX_PACKAGE_BYTES`]
/// plus room for the headers of [`MAX_PACKAGE_ENTRIES`] entries, so a
/// decompression bomb is refused without being held in memory; every declared
/// entry size is checked before its bytes are read. When every file shares one
/// leading directory component it is stripped, which is how a repository
/// archive wraps its package. An absolute path or a `..` component is refused.
///
/// # Errors
///
/// Returns [`PluginError::Archive`] for bytes that are not a gzipped tarball,
/// [`PluginError::Escape`] for a path that leaves the root, and
/// [`PluginError::TooLarge`] past a limit.
pub fn extract_archive(
    bytes: &[u8],
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    extract_archive_subdir(bytes, None, skipped)
}

/// Unpacks a `.tar.gz` into a package file map, reading the package at
/// `subdir` when the source names one.
///
/// The archive wrapper's one shared leading directory is stripped first, as
/// [`extract_archive`] does, and only then is the package under `subdir`
/// selected: the subdirectory prefix is removed so the package's files sit at
/// the package root. Without a subdirectory the map is that of
/// [`extract_archive`]. With a subdirectory the archive stream is read twice:
/// once to find the shared wrapper root and refuse an escaping entry anywhere
/// in the archive, and once to read only the entries under `subdir`. The whole
/// stream is bounded by a 32 MiB expansion limit and a 10,000-entry limit, and
/// only entries under `subdir` count toward the single-package limits
/// ([`MAX_PACKAGE_ENTRIES`], [`MAX_PACKAGE_FILES`], [`MAX_PACKAGE_FILE_BYTES`],
/// and [`MAX_PACKAGE_BYTES`]). A non-regular entry outside `subdir` is ignored
/// and not reported in `skipped`; one inside is reported by its
/// package-relative path. When the archive holds no regular file under
/// `subdir`, the read is refused whole: no partial package is returned.
///
/// # Errors
///
/// Returns the errors of [`extract_archive`], [`PluginError::InvalidSource`]
/// for a subdirectory that is not a safe relative path, and
/// [`PluginError::Subdir`] when the archive holds no package under it.
pub fn extract_archive_subdir(
    bytes: &[u8],
    subdir: Option<&str>,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let Some(subdir) = subdir else {
        return Ok(strip_root(extract_tar_gz(bytes, skipped)?));
    };
    require_valid_subdir(subdir)?;

    extract_monorepo_subdir(bytes, subdir, skipped)
}

/// Extracts every regular file of a `.tar.gz` into a package file map.
fn extract_tar_gz(
    bytes: &[u8],
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    // Each entry costs a tar header of at most a few blocks; the room is a
    // coarse bound, so a valid archive of many long names is not refused for
    // its headers alone.
    let overhead = (MAX_PACKAGE_ENTRIES as u64).saturating_mul(4096);
    let limit = MAX_PACKAGE_BYTES.saturating_add(overhead);
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(CappedReader::new(decoder, limit));
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0_u64;
    let mut entries_seen = 0_usize;
    let mut regular_files = 0_usize;
    let entries = archive.entries().map_err(archive_error)?;
    for entry in entries {
        let mut entry = entry.map_err(archive_error)?;
        // Every entry counts, including a directory, a link, and an entry that
        // carries no data: a tarball of empty entries still costs its headers.
        count_entry(&mut entries_seen)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        let named = entry.path().map_err(archive_error)?;
        let Some(name) = named.to_str() else {
            return Err(PluginError::Archive(
                "a package path is not text".to_owned(),
            ));
        };
        if !kind.is_file() {
            skipped.push(format!(
                "{name}: a package entry is not a regular file, skipped"
            ));
            continue;
        }
        count_regular_file(&mut regular_files)?;
        // The key is owned here, so the entry is free to be read from.
        let key = normalize(name)?;
        // A declared size past the limit is refused before any byte of it is
        // read, so an oversized entry is never held whole in memory. `entry.size()`
        // honors PAX `size` extensions as well as the tar header field.
        let size = entry.size();
        if size > MAX_PACKAGE_FILE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "the package file `{key}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
            )));
        }
        if total.saturating_add(size) > MAX_PACKAGE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "a package is more than {MAX_PACKAGE_BYTES} bytes"
            )));
        }
        let mut entry_bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        (&mut entry)
            .take(MAX_PACKAGE_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut entry_bytes)
            .map_err(archive_error)?;
        if entry_bytes.len() as u64 > MAX_PACKAGE_FILE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "the package file `{key}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
            )));
        }
        insert(&mut files, &mut total, key, entry_bytes)?;
    }

    Ok(files)
}

/// Opens one monorepo archive stream under the repository archive limits.
fn monorepo_archive(bytes: &[u8]) -> tar::Archive<CappedReader<flate2::read::GzDecoder<&[u8]>>> {
    let decoder = flate2::read::GzDecoder::new(bytes);

    tar::Archive::new(CappedReader::new(decoder, MAX_MONOREPO_ARCHIVE_BYTES))
}

/// Refuses one monorepo archive past its overall entry limit.
fn count_monorepo_entry(entries: &mut usize) -> Result<(), PluginError> {
    *entries = entries.saturating_add(1);
    if *entries > MAX_MONOREPO_ENTRIES {
        return Err(PluginError::TooLarge(format!(
            "a repository archive carries more than {MAX_MONOREPO_ENTRIES} entries"
        )));
    }

    Ok(())
}

/// Returns one archive entry's path text.
fn entry_path<R: std::io::Read>(entry: &tar::Entry<'_, R>) -> Result<String, PluginError> {
    let named = entry.path().map_err(archive_error)?;
    let Some(name) = named.to_str() else {
        return Err(PluginError::Archive(
            "a package path is not text".to_owned(),
        ));
    };

    Ok(name.to_owned())
}

/// Returns the one leading directory every regular file of a monorepo archive
/// shares, when there is one.
///
/// This is the wrapper root [`strip_root`] removes from a whole package
/// archive, found before a subdirectory is selected. Every regular entry's
/// path is normalized, so an entry that leaves the package root is refused
/// wherever it sits in the archive. Non-regular entries do not decide the
/// root, matching the whole-package read.
fn monorepo_shared_root(bytes: &[u8]) -> Result<Option<String>, PluginError> {
    let mut archive = monorepo_archive(bytes);
    let mut entries_seen = 0_usize;
    let mut root: Option<String> = None;
    let mut has_regular_file = false;
    let mut unshared = false;
    let entries = archive.entries().map_err(archive_error)?;
    for entry in entries {
        let entry = entry.map_err(archive_error)?;
        count_monorepo_entry(&mut entries_seen)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        let name = entry_path(&entry)?;
        if !kind.is_file() {
            continue;
        }
        let key = normalize(&name)?;
        has_regular_file = true;
        if unshared {
            continue;
        }
        match key.split_once('/').map(|(head, _)| head) {
            Some(head) => match root.as_deref() {
                None => root = Some(head.to_owned()),
                Some(current) if current == head => {}
                Some(_) => {
                    root = None;
                    unshared = true;
                }
            },
            None => {
                root = None;
                unshared = true;
            }
        }
    }

    Ok(if has_regular_file && !unshared {
        root
    } else {
        None
    })
}

/// Streams a monorepo archive and reads only the package under `subdir`.
fn extract_monorepo_subdir(
    bytes: &[u8],
    subdir: &str,
    skipped: &mut Vec<String>,
) -> Result<BTreeMap<String, Vec<u8>>, PluginError> {
    let root = monorepo_shared_root(bytes)?;
    let mut prefix = String::new();
    if let Some(root) = root {
        prefix.push_str(&root);
        prefix.push('/');
    }
    prefix.push_str(subdir);
    prefix.push('/');

    let mut archive = monorepo_archive(bytes);
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut total = 0_u64;
    let mut entries_seen = 0_usize;
    let mut package_entries = 0_usize;
    let mut regular_files = 0_usize;
    let entries = archive.entries().map_err(archive_error)?;
    for entry in entries {
        let mut entry = entry.map_err(archive_error)?;
        count_monorepo_entry(&mut entries_seen)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            // A directory entry never carries package data. It counts toward
            // the package's entry limit only when it sits under `subdir`; a
            // directory path outside the package is ignored as the
            // whole-package read ignores it.
            if let Ok(name) = entry_path(&entry)
                && let Ok(key) = normalize(&name)
                && key.strip_prefix(&prefix).is_some()
            {
                count_entry(&mut package_entries)?;
            }
            continue;
        }
        let name = entry_path(&entry)?;
        let key = normalize(&name)?;
        let Some(relative) = key.strip_prefix(&prefix).map(str::to_owned) else {
            continue;
        };
        if !kind.is_file() {
            count_entry(&mut package_entries)?;
            skipped.push(format!(
                "{relative}: a package entry is not a regular file, skipped"
            ));
            continue;
        }
        count_entry(&mut package_entries)?;
        count_regular_file(&mut regular_files)?;
        let size = entry.size();
        if size > MAX_PACKAGE_FILE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "the package file `{relative}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
            )));
        }
        if total.saturating_add(size) > MAX_PACKAGE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "a package is more than {MAX_PACKAGE_BYTES} bytes"
            )));
        }
        let mut entry_bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        (&mut entry)
            .take(MAX_PACKAGE_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut entry_bytes)
            .map_err(archive_error)?;
        if entry_bytes.len() as u64 > MAX_PACKAGE_FILE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "the package file `{relative}` is more than {MAX_PACKAGE_FILE_BYTES} bytes"
            )));
        }
        insert(&mut files, &mut total, relative, entry_bytes)?;
    }
    if regular_files == 0 {
        return Err(PluginError::Subdir(subdir.to_owned()));
    }

    Ok(files)
}

/// A reader that refuses to yield more bytes than its cap.
///
/// It is wrapped around a decompressor, so bytes that expand past the cap are
/// never produced. The reader probes one byte past the cap so a stream that
/// ends exactly at it is not refused.
struct CappedReader<R> {
    inner: R,
    remaining: u64,
}

/// The marker a capped read fails with.
#[derive(Debug)]
struct ArchiveTooLarge;

impl std::fmt::Display for ArchiveTooLarge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the package archive expands past its limit")
    }
}

impl std::error::Error for ArchiveTooLarge {}

impl<R> CappedReader<R> {
    /// Caps how many bytes `inner` may yield.
    fn new(inner: R, cap: u64) -> Self {
        Self {
            inner,
            remaining: cap,
        }
    }
}

impl<R: std::io::Read> std::io::Read for CappedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut probe = [0_u8; 1];
            return match self.inner.read(&mut probe)? {
                0 => Ok(0),
                _ => Err(archive_limit_error()),
            };
        }
        let wanted = usize::try_from(self.remaining)
            .unwrap_or(usize::MAX)
            .min(buffer.len());
        let read = self.inner.read(&mut buffer[..wanted])?;
        self.remaining = self.remaining.saturating_sub(read as u64);

        Ok(read)
    }
}

/// Returns the error a capped read fails with.
fn archive_limit_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, ArchiveTooLarge)
}

/// Maps one archive read error, naming a cap overflow as too large.
fn archive_error(error: std::io::Error) -> PluginError {
    if error
        .get_ref()
        .is_some_and(|cause| cause.is::<ArchiveTooLarge>())
    {
        return PluginError::TooLarge(
            "the package archive expands to more bytes than a package may hold".to_owned(),
        );
    }

    PluginError::Archive(error.to_string())
}

/// Returns the digest of a package.
///
/// The digest is the SHA-256, in hex, of every entry in sorted order: the path
/// bytes, a NUL, the length in decimal, a NUL, then the bytes. A `BTreeMap`
/// already iterates in sorted order, so two maps with the same entries answer
/// the same digest however they were built. One pass over one buffer: the
/// digest is never hashed twice.
#[must_use]
pub fn digest(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = Sha256::new();
    for (path, bytes) in files {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(bytes.len().to_string().as_bytes());
        hasher.update([0]);
        hasher.update(bytes);
    }

    hex(&hasher.finalize())
}

/// Returns bytes as lowercase hexadecimal text.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        // Writing to a `String` cannot fail.
        let _ = write!(text, "{byte:02x}");
    }

    text
}

/// Whether one address is one the Space may call or fetch from: HTTPS anywhere,
/// or HTTP on a loopback address, with no user information, query string, or
/// fragment.
///
/// This is §7.2.1's transport rule for MCP endpoints, and the same rule admits
/// a package archive address: a bearer token never comes from a URL, and a
/// fragment names nothing a server answers at. A query string is refused too: a
/// URL a package or an Admin wrote may carry a credential in it, and neither a
/// skipped entry nor an error may echo one.
pub(super) fn addressable(address: &reqwest::Url) -> bool {
    let transport = match address.scheme() {
        "https" => address.has_host(),
        "http" => url_is_loopback(address),
        _ => false,
    };

    transport
        && address.username().is_empty()
        && address.password().is_none()
        && address.query().is_none()
        && address.fragment().is_none()
}

/// Refuses an address the Space does not fetch a package from: HTTPS anywhere,
/// or HTTP on a loopback address, with no user information, query string, or
/// fragment.
fn require_addressable(address: &reqwest::Url) -> Result<(), PluginError> {
    if addressable(address) {
        return Ok(());
    }

    Err(PluginError::Fetch(
        "a package archive address is https, or http on a loopback address, and carries no user \
         information, query string, or fragment"
            .to_owned(),
    ))
}

/// Returns why one request failed, without repeating the URL it named.
fn fetch_error(error: reqwest::Error) -> PluginError {
    let reason = if error.is_timeout() {
        "the request timed out"
    } else if error.is_connect() {
        "the connection failed"
    } else if error.is_body() || error.is_decode() {
        "the response body could not be read"
    } else if error.is_redirect() {
        "a redirect could not be followed"
    } else if error.is_builder() || error.is_request() {
        "the request could not be sent"
    } else {
        "the request failed"
    };

    PluginError::Fetch(reason.to_owned())
}

/// Returns where a redirect answer points, or `None` when it is not one.
fn redirect(response: &reqwest::Response) -> Option<&str> {
    if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }

    response
        .headers()
        .get(reqwest::header::LOCATION)?
        .to_str()
        .ok()
}

/// Reads a body as it arrives, refusing one past [`MAX_PACKAGE_BYTES`].
async fn read_body(response: reqwest::Response) -> Result<Vec<u8>, PluginError> {
    let mut bytes = Vec::new();
    let mut total = 0_u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(fetch_error)?;
        // The limit is applied to what has arrived, so a body larger than a
        // package may be is refused without ever being held whole.
        total = total.saturating_add(chunk.len() as u64);
        if total > MAX_PACKAGE_BYTES {
            return Err(PluginError::TooLarge(format!(
                "a package is more than {MAX_PACKAGE_BYTES} bytes"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }

    Ok(bytes)
}

/// Adds one read file to a package map, applying the byte limits.
///
/// What a package may hold is counted by its reader: a directory tree, a
/// tarball, and a fetched body are bounded by different walks.
fn insert(
    files: &mut BTreeMap<String, Vec<u8>>,
    total: &mut u64,
    path: String,
    bytes: Vec<u8>,
) -> Result<(), PluginError> {
    if bytes.len() as u64 > MAX_PACKAGE_FILE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "one package file is more than {MAX_PACKAGE_FILE_BYTES} bytes"
        )));
    }
    *total = total.saturating_add(bytes.len() as u64);
    if *total > MAX_PACKAGE_BYTES {
        return Err(PluginError::TooLarge(format!(
            "a package is more than {MAX_PACKAGE_BYTES} bytes"
        )));
    }
    files.insert(path, bytes);

    Ok(())
}

/// Returns one package-relative path, or refuses a path that leaves the root.
///
/// A package path is relative to the plugin root: no component may be `..`,
/// and no component may hold a separator that another platform's filesystem
/// would read as one.
fn normalize(raw: &str) -> Result<String, PluginError> {
    let escape = |cause: &str| PluginError::Escape(format!("{raw} {cause}"));
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(escape("is not a relative path"));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(escape("leaves the plugin root")),
            part if part.contains('\\') || part.contains('\0') => {
                return Err(escape("holds a separator inside a component"));
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(escape("names no file"));
    }

    Ok(parts.join("/"))
}

/// Strips the one leading directory component every entry shares, which is how
/// a repository archive wraps its package.
fn strip_root(files: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
    let Some(first) = files.keys().next() else {
        return files;
    };
    let Some((root, _)) = first.split_once('/') else {
        return files;
    };
    let shared = files
        .keys()
        .all(|key| key.split_once('/').is_some_and(|(head, _)| head == root));
    if !shared {
        return files;
    }

    files
        .into_iter()
        .map(|(key, bytes)| {
            (
                key.split_once('/')
                    .map_or(key.as_str(), |(_, rest)| rest)
                    .to_owned(),
                bytes,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests;
