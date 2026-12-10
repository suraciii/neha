//! Operator-configured package indexes.
//!
//! A package index is one JSON document at `<base>/index.json` that lists the
//! packages an operator's registry offers, with the archive path and digest of
//! each. The Admin names the index base URLs in `<home>/config.toml`; there is
//! no command that manages them.
//!
//! The Space reads an index only when an Admin asks to browse one, and caches
//! the answer for [`INDEX_CACHE_TTL`] so a page that is opened repeatedly does
//! not refetch every index. A package is installed from its archive below the
//! same base: [`resolve_archive`] refuses a path that leaves the base, and
//! [`fetch_index_archive`] checks the bytes against the digest the index names
//! before they are read as a package.
//!
//! An index is not a source: nothing it names is installed unless an Admin
//! installs that package by name. An entry may still fail to install — the
//! archive may be absent or changed — so an unreadable index or archive is
//! reported per index, and the other indexes still answer.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use futures_util::future::join_all;
use neha::time::Timestamp;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ts_rs::TS;

use crate::net::{EgressResolver, destination_is_allowed};

/// The most indexes an Admin may configure.
pub const MAX_INDEXES: usize = 8;
/// The most bytes one index document may carry.
pub const MAX_INDEX_BYTES: u64 = 5 * 1024 * 1024;
/// The most bytes one package archive may carry.
pub const MAX_ARCHIVE_BYTES: u64 = 8 * 1024 * 1024;
/// The most packages one index may name.
pub const MAX_INDEX_PACKAGES: usize = 500;
/// The most packages one browse page carries from every index together.
pub const MAX_BROWSE_PACKAGES: usize = 800;
/// How long a fetched index stays fresh.
pub const INDEX_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// The most bytes one index base URL may carry.
const MAX_BASE_BYTES: usize = 2048;
/// The most bytes one package entry's name may carry.
pub(crate) const MAX_PACKAGE_NAME_BYTES: usize = 64;
/// The most bytes one package entry's version may carry.
const MAX_PACKAGE_VERSION_BYTES: usize = 128;
/// The most characters one package entry's description may carry.
const MAX_PACKAGE_DESCRIPTION_CHARS: usize = 1000;
/// The most bytes one package entry's category may carry.
const MAX_PACKAGE_CATEGORY_BYTES: usize = 64;
/// The most keywords one package entry may carry.
const MAX_PACKAGE_KEYWORDS: usize = 10;
/// The most bytes one package entry's keyword may carry.
const MAX_PACKAGE_KEYWORD_BYTES: usize = 32;
/// The most bytes one package entry's archive path may carry.
const MAX_ARCHIVE_PATH_BYTES: usize = 512;
/// The most characters one browse page shows of a description.
const MAX_VIEW_DESCRIPTION_CHARS: usize = 300;

/// The version of the index document this build reads.
pub const INDEX_VERSION: u32 = 1;

/// How long one index or archive request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one index or archive connection may take to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Why one configured base URL is not one the Space fetches from.
const BASE_RULE: &str = "is an https URL with no query or fragment";

/// Parses and normalizes one configured index base URL.
///
/// The base names the directory the index lives under: `index.json` and every
/// archive path resolve below it. A base carries no query or fragment and keeps
/// no trailing slashes, so two spellings of one base name one cache entry. The
/// path may be empty, which makes the host the index's directory.
///
/// HTTPS is required everywhere. Plain HTTP is accepted only on a loopback
/// address, which is how a test or a Space on this machine is served an index;
/// a configured index is otherwise expected to be a remote HTTPS registry.
///
/// # Errors
///
/// Returns the reason, as the rest of a sentence, when the text is not a base:
/// it is too long or carries a control character, or it does not parse as an
/// https URL with a host and without a query or fragment.
pub fn parse_base(raw: &str) -> Result<String, String> {
    Ok(base_parts(raw)?.0)
}

/// Returns the comparison key that decides whether two bases name one index.
///
/// A base keeps the spelling its operator wrote, and that spelling is the
/// address the Space fetches. Two spellings can still address one document, so
/// the configuration compares keys: a percent-encoded unreserved byte is
/// decoded (`%7E` is `~`), and every remaining escape uses uppercase hex. A
/// reserved escape stays an escape, because `%2F` and `/` need not name one
/// path to the server.
pub fn base_key(base: &str) -> String {
    let characters: Vec<char> = base.chars().collect();
    let mut key = String::with_capacity(base.len());
    let mut index = 0;
    while index < characters.len() {
        if characters[index] == '%'
            && index + 2 < characters.len()
            && let (Some(high), Some(low)) = (
                hex_value(characters[index + 1]),
                hex_value(characters[index + 2]),
            )
        {
            let byte = high << 4 | low;
            let decoded = byte as char;
            if decoded.is_ascii_alphanumeric() || matches!(decoded, '-' | '.' | '_' | '~') {
                key.push(decoded);
            } else {
                key.push('%');
                for nibble in [high, low] {
                    key.push(
                        std::char::from_digit(u32::from(nibble), 16)
                            .unwrap()
                            .to_ascii_uppercase(),
                    );
                }
            }
            index += 3;
            continue;
        }
        // A malformed escape is not an escape. Its `%` becomes a byte no
        // base text can carry, because parse_base refuses control characters
        // and an encoded `%00` stays the three characters `%00`. A plain
        // `%` here could collide with a valid escape sequence that follows.
        if characters[index] == '%' {
            key.push('\u{0}');
        } else {
            key.push(characters[index]);
        }
        index += 1;
    }

    key
}

/// Returns one hexadecimal digit's value.
fn hex_value(character: char) -> Option<u8> {
    character.to_digit(16).map(|value| value as u8)
}

/// Returns one base's normalized text, parsed address, and trimmed path.
fn base_parts(raw: &str) -> Result<(String, Url, String), String> {
    if raw.is_empty() || raw.len() > MAX_BASE_BYTES || raw.chars().any(char::is_control) {
        return Err(format!("is 1 to {MAX_BASE_BYTES} printable bytes"));
    }
    let mut address = Url::parse(raw).map_err(|_| BASE_RULE.to_owned())?;
    let transport = match address.scheme() {
        "https" => address.has_host(),
        "http" => is_loopback(&address),
        _ => false,
    };
    if !transport || address.query().is_some() || address.fragment().is_some() {
        return Err(BASE_RULE.to_owned());
    }
    if !address.username().is_empty() || address.password().is_some() {
        return Err("names no user name or password".to_owned());
    }
    let path = address.path().trim_end_matches('/').to_owned();
    address.set_path(&path);
    address.set_query(None);
    address.set_fragment(None);
    let mut text = address.to_string();
    if path.is_empty() {
        // A special URL always serializes a path, and the root path is the one
        // separator. The normalized root base names no path.
        text.truncate(text.trim_end_matches('/').len());
    }
    // Percent encoding may make the normalized form longer than the text the
    // operator wrote, and this text is what a record and a page hold.
    if text.len() > MAX_BASE_BYTES {
        return Err(format!("is 1 to {MAX_BASE_BYTES} printable bytes"));
    }
    // The parsed address is read back from the normalized text, so the address
    // a caller builds on and the text a caller sees name the same base.
    let address = Url::parse(&text).map_err(|_| BASE_RULE.to_owned())?;

    Ok((text, address, path))
}

/// Whether the address is on this machine, so HTTP needs no certificate.
fn is_loopback(address: &Url) -> bool {
    match address.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback()),
        None => false,
    }
}

/// What one index document names.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexDocument {
    /// The document format; only [`INDEX_VERSION`] is read.
    pub version: u32,
    /// The packages the index offers, unique by name.
    pub packages: Vec<IndexPackage>,
}

/// One package an index offers.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexPackage {
    /// The package's name in the index, which is one key of an install.
    pub name: String,
    /// The version the index declares, when it declares one.
    pub version: Option<String>,
    /// What the package is, when the index says.
    pub description: Option<String>,
    /// The shelf the index files it under, when it files one.
    pub category: Option<String>,
    /// The search words the index gives it.
    pub keywords: Vec<String>,
    /// The `.tar.gz` path, relative to the base URL.
    pub archive: String,
    /// The SHA-256 of the archive's bytes, as lowercase hexadecimal.
    pub sha256: String,
}

/// One index document as it is written, before its values are checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDocument {
    version: u32,
    packages: Vec<RawPackage>,
}

/// One package entry as it is written, before its values are checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPackage {
    name: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    keywords: Vec<String>,
    archive: String,
    sha256: String,
}

/// Reads one index document's bytes.
///
/// The document is closed: an unknown field anywhere refuses the whole index,
/// so a document written for a later format is not read as this one. The
/// version is checked before the entries, and the entries are checked one by
/// one; the first defect is the reason the index is unavailable.
fn parse_document(bytes: &[u8]) -> Result<IndexDocument, String> {
    let document: RawDocument = serde_json::from_slice(bytes)
        .map_err(|_| "the index is not the JSON this build reads".to_owned())?;
    if document.version != INDEX_VERSION {
        return Err(format!(
            "the index names version {}, and this Space reads version {INDEX_VERSION}",
            document.version
        ));
    }
    if document.packages.len() > MAX_INDEX_PACKAGES {
        return Err(format!(
            "the index names more than {MAX_INDEX_PACKAGES} packages"
        ));
    }
    let mut names = HashSet::with_capacity(document.packages.len());
    let mut packages = Vec::with_capacity(document.packages.len());
    for package in document.packages {
        if !valid_package_name(&package.name) {
            return Err(format!(
                "an index entry's name is 1 to {MAX_PACKAGE_NAME_BYTES} printable bytes"
            ));
        }
        if !names.insert(package.name.clone()) {
            return Err(format!(
                "the index names the package `{}` more than once",
                package.name
            ));
        }
        if let Some(version) = &package.version
            && !printable_at_most(version, MAX_PACKAGE_VERSION_BYTES)
        {
            return Err(format!(
                "the index entry `{}` has a version that is at most \
                 {MAX_PACKAGE_VERSION_BYTES} printable bytes",
                package.name
            ));
        }
        if let Some(description) = &package.description
            && (description.chars().count() > MAX_PACKAGE_DESCRIPTION_CHARS
                || description.chars().any(char::is_control))
        {
            return Err(format!(
                "the index entry `{}` has a description that is at most \
                 {MAX_PACKAGE_DESCRIPTION_CHARS} characters of text",
                package.name
            ));
        }
        if let Some(category) = &package.category
            && !printable_at_most(category, MAX_PACKAGE_CATEGORY_BYTES)
        {
            return Err(format!(
                "the index entry `{}` has a category that is at most \
                 {MAX_PACKAGE_CATEGORY_BYTES} printable bytes",
                package.name
            ));
        }
        if package.keywords.len() > MAX_PACKAGE_KEYWORDS
            || package
                .keywords
                .iter()
                .any(|keyword| !printable(keyword, MAX_PACKAGE_KEYWORD_BYTES))
        {
            return Err(format!(
                "the index entry `{}` has keywords that are at most {MAX_PACKAGE_KEYWORDS} \
                 entries of 1 to {MAX_PACKAGE_KEYWORD_BYTES} printable bytes",
                package.name
            ));
        }
        if !valid_archive_path(&package.archive) {
            return Err(format!(
                "the index entry `{}` has an archive path that is a package-relative path of 1 \
                 to {MAX_ARCHIVE_PATH_BYTES} bytes",
                package.name
            ));
        }
        if !valid_sha256(&package.sha256) {
            return Err(format!(
                "the index entry `{}` has a digest that is not 64 lowercase hexadecimal \
                 characters",
                package.name
            ));
        }
        packages.push(IndexPackage {
            name: package.name,
            version: package.version,
            description: package.description,
            category: package.category,
            keywords: package.keywords,
            archive: package.archive,
            sha256: package.sha256,
        });
    }

    Ok(IndexDocument {
        version: document.version,
        packages,
    })
}

/// Whether the text is one package name: 1 to 64 printable bytes.
pub(crate) fn valid_package_name(name: &str) -> bool {
    printable(name, MAX_PACKAGE_NAME_BYTES)
}

/// Whether the text is 1 or more bytes, at most `max_bytes` bytes, and holds
/// no control character.
fn printable(text: &str, max_bytes: usize) -> bool {
    !text.is_empty() && printable_at_most(text, max_bytes)
}

/// Whether the text is at most `max_bytes` bytes and holds no control
/// character.
fn printable_at_most(text: &str, max_bytes: usize) -> bool {
    text.len() <= max_bytes && !text.chars().any(char::is_control)
}

/// Whether the text is exactly 64 lowercase hexadecimal characters.
fn valid_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Whether the text is one package-relative path below an index base.
///
/// The path is read as it will be built into the archive's URL, so a path that
/// a URL parser would read as something other than a path below the base — an
/// absolute or scheme-qualified URL, a query, a fragment, another platform's
/// separator — is refused here. No component may be `..`.
fn valid_archive_path(path: &str) -> bool {
    if !(1..=MAX_ARCHIVE_PATH_BYTES).contains(&path.len()) || path.chars().any(char::is_control) {
        return false;
    }
    // Every component is one plain file or directory name. Percent escapes,
    // backslashes, and queries are refused rather than resolved: a proxy or an
    // origin that decodes or normalizes them differently could read a path the
    // Space did not check. Dot segments and empty components are refused for
    // the same reason.
    path.split('/').all(|component| {
        !component.is_empty()
            && component != "."
            && component != ".."
            && component.chars().all(|character| {
                character.is_ascii_alphanumeric()
                    || matches!(character, '-' | '_' | '.' | '~' | '+' | '@' | ',')
            })
    })
}

/// Resolves one archive path the index names under the index's base.
///
/// The answer keeps the base's scheme, host, and port — it is the base address
/// with one path segment appended — and its path stays at or below the base's.
/// An absolute address, a scheme-relative one, or a path component that leaves
/// the base is refused before any request is made.
///
/// # Errors
///
/// Returns the reason when the base is not a base (see [`parse_base`]) or the
/// archive is not a package-relative path below it.
pub fn resolve_archive(base: &str, archive: &str) -> Result<Url, String> {
    let (_, mut address, path) = base_parts(base)?;
    if !valid_archive_path(archive) {
        return Err(
            "the archive path is a package-relative path below the index's base URL".to_owned(),
        );
    }
    address.set_path(&format!("{path}/{archive}"));
    address.set_query(None);
    address.set_fragment(None);
    // The base address is reused and only its path is replaced, so the archive
    // keeps the base's scheme, host, and port. The check is repeated on the
    // built path so a future join that normalizes a path component cannot put
    // the archive above its base.
    let base_prefix = format!("{path}/");
    if !path.is_empty() && !address.path().starts_with(&base_prefix) {
        return Err("the archive path leaves the index's base URL".to_owned());
    }

    Ok(address)
}

/// Fetches and reads the index one configured base names.
///
/// The request is `<base>/index.json`: HTTPS anywhere, or HTTP on a loopback
/// address, with no redirect followed and a body of at most
/// [`MAX_INDEX_BYTES`]. A non-2xx answer, a body past the limit, or a document
/// this build does not read is the reason the index is unavailable.
///
/// # Errors
///
/// Returns a reason that is shown to an Admin and carries no address.
pub async fn fetch_index(
    base: &str,
    security: crate::config::SecurityPolicy,
) -> Result<IndexDocument, String> {
    let (_, mut address, path) = base_parts(base)?;
    address.set_path(&format!("{path}/index.json"));
    let bytes = fetch_bytes(&address, MAX_INDEX_BYTES, "the index", security).await?;

    parse_document(&bytes)
}

/// Fetches one archive and checks it against the digest the index named.
///
/// A downloaded archive is data: the digest is what makes it the bytes the
/// index listed, and a mismatch is refused before the bytes are read as a
/// package.
///
/// # Errors
///
/// Returns a reason that is shown to an Admin and carries no address.
pub async fn fetch_index_archive(
    address: &Url,
    expected_sha256: &str,
    security: crate::config::SecurityPolicy,
) -> Result<Vec<u8>, String> {
    let bytes = fetch_bytes(address, MAX_ARCHIVE_BYTES, "the archive", security).await?;
    if hex(&Sha256::digest(&bytes)) != expected_sha256 {
        return Err("the archive does not match the index's digest".to_owned());
    }

    Ok(bytes)
}

/// Fetches one URL with the limits every index request shares.
async fn fetch_bytes(
    address: &Url,
    limit: u64,
    what: &str,
    security: crate::config::SecurityPolicy,
) -> Result<Vec<u8>, String> {
    // reqwest connects IP literals without calling the DNS resolver.
    if !security.allow_private_endpoints
        && !destination_is_allowed(address.host_str().unwrap_or_default(), false)
    {
        return Err(format!("{what} names an address the Space will not reach"));
    }
    let mut builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        // One index or archive is one answer; a slow server cannot hold the
        // request open past this.
        .timeout(REQUEST_TIMEOUT)
        // An index names exact addresses, and a redirect would move the request
        // outside the base the caller checked.
        .redirect(reqwest::redirect::Policy::none());
    if !security.allow_private_endpoints {
        // A proxy would resolve the destination outside the policy below.
        builder = builder.no_proxy().dns_resolver(Arc::new(EgressResolver {
            allow_loopback: false,
        }));
    }
    let client = builder
        .build()
        .map_err(|_| format!("{what} fetch client could not be built"))?;
    let response = client
        .get(address.clone())
        .send()
        .await
        .map_err(|error| format!("{what} could not be fetched: {}", fetch_reason(&error)))?;
    if !response.status().is_success() {
        return Err(format!("{what} answered {}", response.status()));
    }
    read_limited(response, limit, what).await
}

/// Reads a body as it arrives, refusing one past `limit`.
async fn read_limited(
    response: reqwest::Response,
    limit: u64,
    what: &str,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut total = 0_u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|error| format!("{what} could not be read: {}", fetch_reason(&error)))?;
        // The limit is applied to what has arrived, so a body larger than an
        // index or archive may be is refused without ever being held whole.
        total = total.saturating_add(chunk.len() as u64);
        if total > limit {
            return Err(format!("{what} is more than {limit} bytes"));
        }
        bytes.extend_from_slice(&chunk);
    }

    Ok(bytes)
}

/// Returns why one request failed, without repeating the address it named.
fn fetch_reason(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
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
    }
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

/// One index the Space read, with when it read it.
struct CachedIndex {
    /// When the fetch finished, for the cache's freshness decision.
    fetched_at: Instant,
    /// The wall-clock instant the fetch answered with, for the page.
    fetched_at_wall: Timestamp,
    /// The document the fetch read.
    document: IndexDocument,
}

/// The package indexes this Space has read, by base URL.
///
/// The map holds one fresh answer per base for [`INDEX_CACHE_TTL`]; a refresh
/// asks again and replaces it. A failed fetch never replaces a fresh answer, so
/// one unreachable moment does not blind a page that could still show the last
/// index.
#[derive(Default)]
pub struct PackageIndexCache {
    inner: Mutex<HashMap<String, CachedIndex>>,
}

/// Compatibility alias for [`PackageIndexCache`].
pub type PluginIndexCache = PackageIndexCache;

impl PackageIndexCache {
    /// Returns one index, from the cache when it is fresh.
    ///
    /// `refresh` asks the index again even when the cache is fresh; the answer
    /// then replaces the cached one. A failure is returned as the reason the
    /// index is unavailable, and the cached answer — fresh or stale — is left
    /// as it was.
    pub async fn document(
        &self,
        base: &str,
        refresh: bool,
        security: crate::config::SecurityPolicy,
    ) -> Result<(IndexDocument, Option<Timestamp>), String> {
        if !refresh && let Some((document, fetched_at_wall)) = cached_document(&self.inner, base) {
            return Ok((document, Some(fetched_at_wall)));
        }
        let document = fetch_index(base, security).await?;
        let fetched_at_wall = Timestamp::now();
        if let Ok(mut cache) = self.inner.lock() {
            cache.insert(
                base.to_owned(),
                CachedIndex {
                    fetched_at: Instant::now(),
                    fetched_at_wall,
                    document: document.clone(),
                },
            );
        }

        Ok((document, Some(fetched_at_wall)))
    }
}

/// Returns one cached index while it is fresh.
fn cached_document(
    cache: &Mutex<HashMap<String, CachedIndex>>,
    base: &str,
) -> Option<(IndexDocument, Timestamp)> {
    let cache = cache.lock().ok()?;
    let cached = cache.get(base)?;
    // The clone happens under the lock and no await happens while it is held:
    // an index document is small next to the fetch it spares.
    let fresh = cached.fetched_at.elapsed() < INDEX_CACHE_TTL;
    let document = fresh.then(|| cached.document.clone());
    let fetched_at_wall = cached.fetched_at_wall;

    document.map(|document| (document, fetched_at_wall))
}

/// One configured package index, as a browse page states it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PackageIndexView {
    /// The configured base URL, or the built-in official directory's URI.
    pub url: String,
    /// `"ready"` when the index was read, `"unavailable"` otherwise.
    pub state: String,
    /// Why the index is unavailable, when it is.
    pub error: Option<String>,
    /// When the index was fetched, when it was read.
    pub fetched_at: Option<Timestamp>,
}

/// One package an index offers, as a browse page states it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct IndexEntryView {
    /// The position of the index in [`PackageBrowseView::indexes`].
    pub index: usize,
    /// The package's name in the index.
    pub name: String,
    /// The version the index declares.
    pub version: Option<String>,
    /// What the package is, clipped to what a page shows.
    pub description: Option<String>,
    /// The shelf the index files it under.
    pub category: Option<String>,
    /// The search words the index gives it.
    pub keywords: Vec<String>,
    /// Whether the Space holds a package under the same name.
    pub installed: bool,
    /// The icon as a data URL for a built-in package; remote entries have none.
    pub icon: Option<String>,
    /// The installed package's version under the same name, when it names one.
    pub installed_version: Option<String>,
    /// Whether the same source identity offers a parseable newer SemVer version.
    pub update_available: bool,
}

/// What the Space holds under one package name, for Browse's derived fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPackage {
    /// The installed package's name.
    pub name: String,
    /// The version its record holds, when it names one.
    pub version: Option<String>,
    /// The digest of its installed content.
    pub digest: String,
    /// The source its installation record names.
    pub source: String,
    /// The exact index, repository, or directory identity its record names.
    pub source_identity: Option<String>,
}

/// The built-in directory and configured indexes, with the packages they offer.
///
/// When enabled, the built-in directory comes first, followed by the configured
/// indexes in their configured order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PackageBrowseView {
    /// One entry per available directory or configured index, built-in first.
    pub indexes: Vec<PackageIndexView>,
    /// The packages of the directories that answered, in the same order.
    pub packages: Vec<IndexEntryView>,
    /// Whether some package the indexes offer is not in `packages`.
    pub truncated: bool,
}

/// Reads every configured index and assembles one browse page.
///
/// Every index is fetched concurrently; a failure is that index's own and does
/// not stop the others. The views keep the configured order, and the packages
/// of the ready indexes follow in that same order, at most
/// [`MAX_BROWSE_PACKAGES`] of them in all; a page that leaves packages out says
/// so. The optional built-in directory is embedded, needs no fetch, and comes
/// first. A package is marked installed when the Space holds one under the same
/// name. An entry has an update only when the installed source identity is
/// exactly this directory's identity and both versions parse as SemVer with the
/// offered version newer. Old records without an identity never claim an
/// update, and a same-version content change is not an update.
pub async fn browse(
    indexes: &[String],
    cache: &PackageIndexCache,
    installed: &[InstalledPackage],
    builtin: bool,
    refresh: bool,
    security: crate::config::SecurityPolicy,
) -> PackageBrowseView {
    let answers = join_all(indexes.iter().map(|base| async move {
        let answer = cache.document(base, refresh, security).await;

        (base.clone(), answer)
    }))
    .await;
    let mut views = Vec::with_capacity(answers.len() + usize::from(builtin));
    let mut packages = Vec::new();
    let mut truncated = false;
    let mut position = 0;
    if builtin {
        views.push(PackageIndexView {
            url: crate::builtin_plugins::OFFICIAL.to_owned(),
            state: "ready".to_owned(),
            error: None,
            fetched_at: None,
        });
        for package in crate::builtin_plugins::entries() {
            if packages.len() >= MAX_BROWSE_PACKAGES {
                truncated = true;
                break;
            }
            let held = installed.iter().find(|held| held.name == package.name);
            let update_available = held.is_some_and(|held| {
                held.source_identity.as_deref() == Some(crate::builtin_plugins::OFFICIAL)
                    && newer_version(Some(package.version), held.version.as_deref())
            });
            packages.push(IndexEntryView {
                index: position,
                name: package.name.to_owned(),
                version: Some(package.version.to_owned()),
                description: Some(package.description.to_owned()),
                category: Some(package.category.to_owned()),
                keywords: package
                    .keywords
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect(),
                installed: held.is_some(),
                icon: Some(package.icon.to_owned()),
                installed_version: held.and_then(|held| held.version.clone()),
                update_available,
            });
        }
        position += 1;
    }
    for (base, answer) in answers {
        match answer {
            Ok((document, fetched_at)) => {
                let source_identity = crate::plugins::index_source_identity(&base);
                views.push(PackageIndexView {
                    url: base,
                    state: "ready".to_owned(),
                    error: None,
                    fetched_at,
                });
                for package in document.packages {
                    if packages.len() >= MAX_BROWSE_PACKAGES {
                        truncated = true;
                        break;
                    }
                    let held = installed.iter().find(|held| held.name == package.name);
                    let update_available = held.is_some_and(|held| {
                        held.source_identity.as_deref() == Some(source_identity.as_str())
                            && newer_version(package.version.as_deref(), held.version.as_deref())
                    });
                    packages.push(IndexEntryView {
                        index: position,
                        installed: held.is_some(),
                        name: package.name,
                        version: package.version,
                        description: package
                            .description
                            .map(|text| clip_chars(&text, MAX_VIEW_DESCRIPTION_CHARS)),
                        category: package.category,
                        keywords: package.keywords,
                        icon: None,
                        installed_version: held.and_then(|held| held.version.clone()),
                        update_available,
                    });
                }
            }
            Err(reason) => views.push(PackageIndexView {
                url: base,
                state: "unavailable".to_owned(),
                error: Some(reason),
                fetched_at: None,
            }),
        }
        position += 1;
    }

    PackageBrowseView {
        indexes: views,
        packages,
        truncated,
    }
}

/// Whether both versions parse as SemVer and the offered one is newer.
pub(crate) fn newer_version(offered: Option<&str>, current: Option<&str>) -> bool {
    match (
        offered.and_then(|version| semver::Version::parse(version).ok()),
        current.and_then(|version| semver::Version::parse(version).ok()),
    ) {
        (Some(offered), Some(current)) => offered.cmp_precedence(&current).is_gt(),
        _ => false,
    }
}

/// Returns at most `max_chars` characters of the text, cut at a character.
fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(max_chars).collect();
    clipped.push('…');

    clipped
}

#[cfg(test)]
mod tests;
