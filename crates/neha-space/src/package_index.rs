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
pub async fn fetch_index(base: &str) -> Result<IndexDocument, String> {
    let (_, mut address, path) = base_parts(base)?;
    address.set_path(&format!("{path}/index.json"));
    let bytes = fetch_bytes(&address, MAX_INDEX_BYTES, "the index").await?;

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
pub async fn fetch_index_archive(address: &Url, expected_sha256: &str) -> Result<Vec<u8>, String> {
    let bytes = fetch_bytes(address, MAX_ARCHIVE_BYTES, "the archive").await?;
    if hex(&Sha256::digest(&bytes)) != expected_sha256 {
        return Err("the archive does not match the index's digest".to_owned());
    }

    Ok(bytes)
}

/// Fetches one URL with the limits every index request shares.
async fn fetch_bytes(address: &Url, limit: u64, what: &str) -> Result<Vec<u8>, String> {
    // reqwest connects IP literals without calling the DNS resolver.
    if crate::hosting::is_multi_space()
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
    if crate::hosting::is_multi_space() {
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
    ) -> Result<(IndexDocument, Option<Timestamp>), String> {
        if !refresh && let Some((document, fetched_at_wall)) = cached_document(&self.inner, base) {
            return Ok((document, Some(fetched_at_wall)));
        }
        let document = fetch_index(base).await?;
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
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
) -> PackageBrowseView {
    let answers = join_all(indexes.iter().map(|base| async move {
        let answer = cache.document(base, refresh).await;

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
fn newer_version(offered: Option<&str>, current: Option<&str>) -> bool {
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
mod tests {
    use std::time::{Duration, Instant};

    use neha::time::Timestamp;
    use serde_json::json;

    use crate::plugins::{index_source_identity, repository_source_identity};

    use super::{
        CachedIndex, INDEX_CACHE_TTL, IndexDocument, InstalledPackage, MAX_BROWSE_PACKAGES,
        MAX_INDEX_PACKAGES, PackageIndexCache, base_key, base_parts, browse, parse_base,
        parse_document, resolve_archive,
    };

    /// A digest an index may name.
    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn the_legacy_module_path_keeps_the_package_index_api() {
        let cache: crate::plugin_index::PluginIndexCache =
            crate::package_index::PackageIndexCache::default();
        let _: crate::plugin_index::PackageIndexCache = cache;
        let _: crate::plugin_index::PackageBrowseView = crate::package_index::PackageBrowseView {
            indexes: Vec::new(),
            packages: Vec::new(),
            truncated: false,
        };
    }

    /// The validated form of one valid package entry.
    fn valid_package(name: &str) -> IndexDocument {
        parse_document(&document(1, vec![package(name)])).unwrap()
    }

    /// One package entry as an index document writes it.
    fn package(name: &str) -> serde_json::Value {
        json!({
            "name": name,
            "version": "1.2.0",
            "description": "Weekly reports.",
            "category": "productivity",
            "keywords": ["reports", "weekly"],
            "archive": "packages/reports-1.2.0.tar.gz",
            "sha256": SHA,
        })
    }

    /// One document's bytes.
    fn document(version: u32, packages: Vec<serde_json::Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({"version": version, "packages": packages})).unwrap()
    }

    /// Reads one document built from `packages`.
    fn parse(version: u32, packages: Vec<serde_json::Value>) -> Result<IndexDocument, String> {
        parse_document(&document(version, packages))
    }

    #[test]
    fn a_valid_index_names_its_packages() {
        let parsed = parse(1, vec![package("reports")]).unwrap();

        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.packages.len(), 1);
        let package = &parsed.packages[0];
        assert_eq!(package.name, "reports");
        assert_eq!(package.version.as_deref(), Some("1.2.0"));
        assert_eq!(package.description.as_deref(), Some("Weekly reports."));
        assert_eq!(package.category.as_deref(), Some("productivity"));
        assert_eq!(package.keywords, ["reports", "weekly"]);
        assert_eq!(package.archive, "packages/reports-1.2.0.tar.gz");
        assert_eq!(package.sha256, SHA);
    }

    #[test]
    fn an_absent_optional_field_reads_as_none() {
        let parsed = parse(
            1,
            vec![json!({
                "name": "reports",
                "archive": "reports.tar.gz",
                "sha256": SHA,
            })],
        )
        .unwrap();

        let package = &parsed.packages[0];
        assert_eq!(package.version, None);
        assert_eq!(package.description, None);
        assert_eq!(package.category, None);
        assert!(package.keywords.is_empty());
    }

    #[test]
    fn another_document_version_makes_the_index_unavailable() {
        for version in [0_u32, 2] {
            let error = parse(version, vec![package("reports")]).unwrap_err();

            assert!(error.contains("version"), "{error}");
        }
    }

    #[test]
    fn a_duplicate_name_makes_the_index_unavailable() {
        let error = parse(1, vec![package("reports"), package("reports")]).unwrap_err();

        assert!(error.contains("reports"), "{error}");
        assert!(error.contains("more than once"), "{error}");
    }

    #[test]
    fn an_index_entry_must_name_a_package_relative_archive() {
        for archive in [
            "",
            "/packages/reports.tar.gz",
            "../reports.tar.gz",
            "packages/../reports.tar.gz",
            "https://evil.example.com/reports.tar.gz",
            "//evil.example.com/reports.tar.gz",
            "ftp://evil.example.com/reports.tar.gz",
            "packages\\reports.tar.gz",
            "packages/reports.tar.gz?download=1",
            "packages/reports.tar.gz#frag",
            &"a".repeat(513),
        ] {
            let mut entry = package("reports");
            entry["archive"] = json!(archive);

            let error = parse(1, vec![entry]).unwrap_err();

            assert!(
                error.contains("reports") && error.contains("archive"),
                "{archive:?}: {error}"
            );
        }
    }

    #[test]
    fn an_index_entry_must_carry_a_lowercase_digest() {
        for sha256 in [
            "A".repeat(64),
            "a".repeat(63),
            "a".repeat(65),
            "g".repeat(64),
            String::new(),
        ] {
            let mut entry = package("reports");
            entry["sha256"] = json!(sha256);

            let error = parse(1, vec![entry]).unwrap_err();

            assert!(error.contains("digest"), "{sha256:?}: {error}");
        }
    }

    #[test]
    fn an_index_entry_is_bounded() {
        let long = "x".repeat(65);
        let cases: Vec<(&str, serde_json::Value)> = vec![
            ("name", json!("")),
            ("name", json!(long)),
            ("name", json!("a\u{7}b")),
            ("version", json!("1".repeat(129))),
            ("description", json!("x".repeat(1001))),
            ("description", json!("a\nb")),
            ("category", json!("x".repeat(65))),
            (
                "keywords",
                json!(["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"]),
            ),
            ("keywords", json!(["x".repeat(33)])),
            ("keywords", json!([""])),
        ];
        for (field, value) in cases {
            let mut entry = package("reports");
            entry[field] = value;

            assert!(
                parse(1, vec![entry]).is_err(),
                "an entry with an invalid {field} must be refused"
            );
        }
    }

    #[test]
    fn an_index_names_at_most_the_package_limit() {
        let packages = |count: usize| {
            (0..count)
                .map(|index| package(&format!("reports-{index}")))
                .collect::<Vec<_>>()
        };

        assert!(parse(1, packages(MAX_INDEX_PACKAGES)).is_ok());
        let error = parse(1, packages(MAX_INDEX_PACKAGES + 1)).unwrap_err();
        assert!(error.contains(&MAX_INDEX_PACKAGES.to_string()), "{error}");
    }

    #[test]
    fn an_index_document_is_closed() {
        let mut entry = package("reports");
        entry["homepage"] = json!("https://example.com/reports");
        assert!(parse(1, vec![entry]).is_err(), "an unknown entry field");

        let error = parse_document(
            &serde_json::to_vec(&json!({"version": 1, "packages": [], "count": 0})).unwrap(),
        )
        .unwrap_err();
        assert!(error.contains("JSON"), "{error}");
    }

    #[test]
    fn an_index_base_is_https_without_a_query_or_fragment() {
        for (raw, normalized) in [
            (
                "https://packages.example.com",
                "https://packages.example.com",
            ),
            (
                "https://packages.example.com/",
                "https://packages.example.com",
            ),
            (
                "https://packages.example.com/team///",
                "https://packages.example.com/team",
            ),
            (
                "https://packages.example.com:8443/team",
                "https://packages.example.com:8443/team",
            ),
            ("http://127.0.0.1:8099/", "http://127.0.0.1:8099"),
            ("http://localhost:8099/index", "http://localhost:8099/index"),
            ("http://[::1]:8099", "http://[::1]:8099"),
        ] {
            assert_eq!(parse_base(raw).unwrap(), normalized, "{raw}");
        }

        for raw in [
            "",
            "not a URL",
            "packages.example.com",
            "ftp://packages.example.com",
            "http://packages.example.com",
            "https://packages.example.com?download=1",
            "https://packages.example.com/#index",
            "https://",
            &format!("https://packages.example.com/{}", "a".repeat(2048)),
        ] {
            assert!(parse_base(raw).is_err(), "{raw}");
        }
        assert!(
            parse_base("https://packages.example.com/a\nb").is_err(),
            "a control character"
        );
    }

    #[test]
    fn an_archive_resolves_below_its_base() {
        for (base, archive, expected) in [
            (
                "https://packages.example.com",
                "packages/reports-1.2.0.tar.gz",
                "https://packages.example.com/packages/reports-1.2.0.tar.gz",
            ),
            (
                "https://packages.example.com/team",
                "packages/reports.tar.gz",
                "https://packages.example.com/team/packages/reports.tar.gz",
            ),
            (
                "https://packages.example.com:8443/team/",
                "reports.tar.gz",
                "https://packages.example.com:8443/team/reports.tar.gz",
            ),
            (
                "http://127.0.0.1:8099",
                "reports.tar.gz",
                "http://127.0.0.1:8099/reports.tar.gz",
            ),
            (
                "http://localhost:8099/registry",
                "packages/a.tar.gz",
                "http://localhost:8099/registry/packages/a.tar.gz",
            ),
        ] {
            assert_eq!(resolve_archive(base, archive).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn an_archive_may_not_leave_its_base() {
        for archive in [
            "",
            "/packages/reports.tar.gz",
            "//evil.example.com/reports.tar.gz",
            "https://evil.example.com/reports.tar.gz",
            "../reports.tar.gz",
            "packages/../reports.tar.gz",
            "..",
            "packages/reports.tar.gz?download=1",
            "packages/reports.tar.gz#frag",
            "packages\\reports.tar.gz",
            &"a".repeat(513),
        ] {
            assert!(
                resolve_archive("https://packages.example.com/team", archive).is_err(),
                "{archive:?}"
            );
        }
        for base in [
            "http://packages.example.com",
            "ftp://packages.example.com",
            "not a base",
        ] {
            assert!(
                resolve_archive(base, "packages/reports.tar.gz").is_err(),
                "{base}"
            );
        }
    }

    /// A cache with the given entries already read at `fetched_at`.
    fn cache_with(entries: &[(&str, IndexDocument, Instant)]) -> PackageIndexCache {
        let cache = PackageIndexCache::default();
        let mut inner = cache.inner.lock().unwrap();
        for (base, document, fetched_at) in entries {
            inner.insert(
                (*base).to_owned(),
                CachedIndex {
                    fetched_at: *fetched_at,
                    fetched_at_wall: Timestamp::from_microseconds(1_000_000).unwrap(),
                    document: document.clone(),
                },
            );
        }
        drop(inner);

        cache
    }

    #[tokio::test]
    async fn a_fresh_cached_index_is_served_without_a_fetch() {
        // The base is not a URL, so any attempt to fetch it fails: a served
        // answer proves the cache answered.
        let base = "a base no URL names";
        let document = valid_package("reports");
        let cache = cache_with(&[(base, document.clone(), Instant::now())]);

        let (served, fetched_at) = cache.document(base, false).await.unwrap();

        assert_eq!(served, document);
        assert_eq!(
            fetched_at,
            Some(Timestamp::from_microseconds(1_000_000).unwrap())
        );
    }

    #[tokio::test]
    async fn a_stale_cached_index_is_read_again() {
        let base = "a base no URL names";
        let stale = Instant::now()
            .checked_sub(INDEX_CACHE_TTL + Duration::from_secs(1))
            .unwrap();
        let cache = cache_with(&[(base, valid_package("reports"), stale)]);

        assert!(cache.document(base, false).await.is_err());
        assert!(
            cache.inner.lock().unwrap().contains_key(base),
            "a failed fetch leaves the cached answer alone"
        );
    }

    #[tokio::test]
    async fn a_refresh_reads_the_index_again() {
        let base = "a base no URL names";
        let cache = cache_with(&[(base, valid_package("reports"), Instant::now())]);

        assert!(
            cache.document(base, true).await.is_err(),
            "a refresh asks the index, and this base cannot be fetched"
        );
        assert!(cache.inner.lock().unwrap().contains_key(base));
    }

    #[tokio::test]
    async fn browsing_keeps_configured_order_and_merges_the_indexes_that_answered() {
        let mut documented = package("alpha");
        documented["description"] = json!("x".repeat(350));
        let ready = parse(1, vec![documented, package("beta")]).unwrap();
        let cache = cache_with(&[("a base no URL names", ready, Instant::now())]);
        let indexes = ["not a base".to_owned(), "a base no URL names".to_owned()];

        let installed = [InstalledPackage {
            name: "beta".to_owned(),
            version: Some("1.0.0".to_owned()),
            digest: "a".repeat(64),
            source: "https://example.com/beta.tar.gz".to_owned(),
            source_identity: None,
        }];
        let page = browse(&indexes, &cache, &installed, false, false).await;

        assert_eq!(page.indexes.len(), 2);
        assert_eq!(page.indexes[0].url, "not a base");
        assert_eq!(page.indexes[0].state, "unavailable");
        assert!(page.indexes[0].error.is_some());
        assert_eq!(page.indexes[0].fetched_at, None);
        assert_eq!(page.indexes[1].url, "a base no URL names");
        assert_eq!(page.indexes[1].state, "ready");
        assert_eq!(page.indexes[1].error, None);
        assert!(page.indexes[1].fetched_at.is_some());

        assert_eq!(page.packages.len(), 2);
        assert_eq!(page.packages[0].index, 1);
        assert_eq!(page.packages[0].name, "alpha");
        assert!(!page.packages[0].installed);
        let description = page.packages[0].description.as_deref().unwrap();
        assert_eq!(description.chars().count(), 301, "{description}");
        assert!(description.ends_with('…'), "{description}");
        assert_eq!(page.packages[1].name, "beta");
        assert!(page.packages[1].installed);
    }

    #[tokio::test]
    async fn browsing_caps_the_packages_it_shows() {
        let packages = |prefix: &str| {
            (0..MAX_INDEX_PACKAGES)
                .map(|index| package(&format!("{prefix}-{index}")))
                .collect::<Vec<_>>()
        };
        let first = parse(1, packages("first")).unwrap();
        let second = parse(1, packages("second")).unwrap();
        let cache = cache_with(&[
            ("first", first, Instant::now()),
            ("second", second, Instant::now()),
        ]);
        let indexes = ["first".to_owned(), "second".to_owned()];

        let page = browse(&indexes, &cache, &[], true, false).await;

        assert_eq!(page.packages.len(), MAX_BROWSE_PACKAGES);
        assert!(page.truncated, "a capped page says it left packages out");
        let builtin = crate::builtin_plugins::entries().len();
        assert_eq!(page.packages[0].index, 0);
        assert_eq!(page.packages[builtin].index, 1);
        assert_eq!(page.packages[MAX_BROWSE_PACKAGES - 1].index, 2);
    }

    #[tokio::test]
    async fn browsing_puts_builtin_first_and_derives_installed_and_update_fields() {
        const BASE: &str = "https://packages.example.com/team";
        // The installed archive has an older name: identity is the index base,
        // not the current entry's complete archive URL.
        let remote_source = "https://packages.example.com/team/packages/reports-1.0.0.tar.gz";
        let mut reports = package("reports");
        reports["version"] = json!("1.3.0");
        let mut same = package("same");
        same["version"] = json!("1.2.0");
        let mut unknown = package("unknown");
        unknown.as_object_mut().unwrap().remove("version");
        let mut older = package("older");
        older["version"] = json!("1.0.0");
        let mut elsewhere = package("elsewhere");
        elsewhere["version"] = json!("2.0.0");
        let mut other_base = package("other-base");
        other_base["version"] = json!("2.0.0");
        let mut unknown_current = package("unknown-current");
        unknown_current["version"] = json!("2.0.0");
        let mut invalid = package("invalid");
        invalid["version"] = json!("not-semver");
        let mut build = package("build");
        build["version"] = json!("1.3.0+build.2");
        let mut legacy = package("legacy");
        legacy["version"] = json!("2.0.0");
        let ready = parse(
            1,
            vec![
                reports,
                same,
                unknown,
                older,
                elsewhere,
                other_base,
                unknown_current,
                invalid,
                build,
                legacy,
            ],
        )
        .unwrap();
        let cache = cache_with(&[(BASE, ready, Instant::now())]);
        let held = |name: &str, version: Option<&str>, source: &str, identity: Option<String>| {
            InstalledPackage {
                name: name.to_owned(),
                version: version.map(str::to_owned),
                digest: "a".repeat(64),
                source: source.to_owned(),
                source_identity: identity,
            }
        };
        let official = crate::builtin_plugins::OFFICIAL;
        let installed = [
            held(
                "context7",
                Some("1.0.0"),
                official,
                Some(official.to_owned()),
            ),
            held("linear", Some("1.0.0"), official, Some(official.to_owned())),
            held("sentry", Some("0.9.0"), official, Some(official.to_owned())),
            held(
                "reports",
                Some("1.2.0"),
                remote_source,
                Some(index_source_identity(BASE)),
            ),
            held(
                "same",
                Some("1.2.0"),
                remote_source,
                Some(index_source_identity(BASE)),
            ),
            held(
                "unknown",
                None,
                remote_source,
                Some(index_source_identity(BASE)),
            ),
            held(
                "older",
                Some("2.0.0"),
                remote_source,
                Some(index_source_identity(BASE)),
            ),
            held(
                "elsewhere",
                Some("1.0.0"),
                "https://other.example.com/packages/reports-1.2.0.tar.gz",
                Some(index_source_identity("https://other.example.com/catalog")),
            ),
            held(
                "other-base",
                Some("1.0.0"),
                "https://packages.example.com/other/packages/reports-1.2.0.tar.gz",
                Some(index_source_identity("https://packages.example.com/other")),
            ),
            held(
                "unknown-current",
                None,
                remote_source,
                Some(index_source_identity(BASE)),
            ),
            held(
                "invalid",
                Some("1.0.0"),
                remote_source,
                Some(index_source_identity(BASE)),
            ),
            held(
                "build",
                Some("1.3.0+build.1"),
                remote_source,
                Some(index_source_identity(BASE)),
            ),
            held("legacy", Some("1.0.0"), remote_source, None),
        ];

        let page = browse(&[BASE.to_owned()], &cache, &installed, true, false).await;

        assert_eq!(page.indexes.len(), 2);
        assert_eq!(page.indexes[0].url, crate::builtin_plugins::OFFICIAL);
        assert_eq!(page.indexes[0].state, "ready");
        assert_eq!(page.indexes[0].error, None);
        assert_eq!(page.indexes[0].fetched_at, None);
        assert_eq!(page.indexes[1].url, BASE);
        assert!(page.indexes[1].fetched_at.is_some());
        assert!(!page.truncated);

        let entry = |name: &str| {
            page.packages
                .iter()
                .find(|entry| entry.name == name)
                .unwrap()
        };
        assert_eq!(page.packages[0].index, 0);
        assert_eq!(page.packages[0].name, "linear");
        assert!(
            page.packages[0]
                .icon
                .as_ref()
                .unwrap()
                .starts_with("data:image/svg+xml;base64,")
        );
        assert!(entry("notion").icon.is_some());
        assert!(!entry("notion").installed);
        assert_eq!(entry("notion").installed_version, None);
        assert!(!entry("notion").update_available);

        assert!(entry("context7").installed);
        assert_eq!(
            entry("context7").installed_version.as_deref(),
            Some("1.0.0")
        );
        assert!(
            !entry("context7").update_available,
            "the same version at another digest is not an update"
        );
        assert!(entry("linear").installed);
        assert!(
            !entry("linear").update_available,
            "the same version and digest is current"
        );
        assert!(
            entry("sentry").update_available,
            "a newer version from the same source is an update"
        );

        for name in [
            "reports",
            "same",
            "unknown",
            "older",
            "elsewhere",
            "other-base",
            "unknown-current",
            "invalid",
            "build",
            "legacy",
        ] {
            assert_eq!(entry(name).index, 1);
            assert_eq!(entry(name).icon, None, "a remote entry carries no icon");
            assert!(entry(name).installed);
        }
        assert_eq!(entry("reports").installed_version.as_deref(), Some("1.2.0"));
        assert!(
            entry("reports").update_available,
            "a newer version from the same source is an update"
        );
        assert!(!entry("same").update_available);
        assert_eq!(entry("unknown").installed_version, None);
        assert!(
            !entry("unknown").update_available,
            "unknown versions cannot be compared"
        );
        assert!(
            !entry("older").update_available,
            "an older version is not an update"
        );
        assert!(
            !entry("elsewhere").update_available,
            "another source is not an update"
        );
        assert!(
            !entry("other-base").update_available,
            "another base path on the same host is not an update"
        );
        assert_eq!(entry("unknown-current").installed_version, None);
        assert!(
            !entry("unknown-current").update_available,
            "an unknown installed version cannot be compared"
        );
        assert!(
            !entry("invalid").update_available,
            "versions that are not SemVer cannot be compared"
        );
        assert!(
            !entry("build").update_available,
            "build metadata does not change SemVer precedence"
        );
        assert!(
            !entry("legacy").update_available,
            "an old record without a source identity never claims an update"
        );
    }

    #[tokio::test]
    async fn nested_indexes_do_not_share_an_update_identity() {
        const PARENT: &str = "https://packages.example.com/catalog";
        const CHILD: &str = "https://packages.example.com/catalog/team";
        let document = valid_package("reports");
        let cache = cache_with(&[
            (PARENT, document.clone(), Instant::now()),
            (CHILD, document, Instant::now()),
        ]);
        let installed = [InstalledPackage {
            name: "reports".to_owned(),
            version: Some("1.0.0".to_owned()),
            digest: "a".repeat(64),
            source: format!("{CHILD}/packages/reports-1.0.0.tar.gz"),
            source_identity: Some(index_source_identity(CHILD)),
        }];

        let page = browse(
            &[PARENT.to_owned(), CHILD.to_owned()],
            &cache,
            &installed,
            false,
            false,
        )
        .await;

        assert_eq!(page.packages.len(), 2);
        assert_eq!(page.packages[0].index, 0);
        assert_eq!(page.packages[0].name, "reports");
        assert!(
            !page.packages[0].update_available,
            "the parent index did not install this package"
        );
        assert_eq!(page.packages[1].index, 1);
        assert_eq!(page.packages[1].name, "reports");
        assert!(
            page.packages[1].update_available,
            "the child index offers a newer version of what it installed"
        );
    }

    #[tokio::test]
    async fn repository_and_index_identities_do_not_cross_match() {
        const BASE: &str = "https://packages.example.com/catalog";
        let cache = cache_with(&[(BASE, valid_package("reports"), Instant::now())]);
        let installed = |source: String, identity: String| InstalledPackage {
            name: "reports".to_owned(),
            version: Some("1.0.0".to_owned()),
            digest: "a".repeat(64),
            source,
            source_identity: Some(identity),
        };

        let repository = installed(
            format!("{BASE}/repo@{}", "a".repeat(40)),
            repository_source_identity(BASE),
        );
        let page = browse(
            &[BASE.to_owned()],
            &cache,
            std::slice::from_ref(&repository),
            false,
            false,
        )
        .await;
        assert!(
            !page.packages[0].update_available,
            "a repository at the index URL is not an index installation"
        );

        let index = installed(
            format!("{BASE}/packages/reports-1.0.0.tar.gz"),
            index_source_identity(BASE),
        );
        let page = browse(
            &[BASE.to_owned()],
            &cache,
            std::slice::from_ref(&index),
            false,
            false,
        )
        .await;
        assert!(
            page.packages[0].update_available,
            "the same URL as an index identity is an index installation"
        );
    }

    #[tokio::test]
    async fn disabling_the_builtin_directory_leaves_remote_indexes_in_place() {
        let cache = cache_with(&[("remote", valid_package("reports"), Instant::now())]);

        let page = browse(&["remote".to_owned()], &cache, &[], false, false).await;

        assert_eq!(page.indexes.len(), 1);
        assert_eq!(page.indexes[0].url, "remote");
        assert_eq!(page.indexes[0].state, "ready");
        assert_eq!(page.packages.len(), 1);
        assert_eq!(page.packages[0].index, 0);
        assert_eq!(page.packages[0].name, "reports");
        assert_eq!(page.packages[0].icon, None);
    }

    #[test]
    fn an_archive_path_is_plain_relative_components() {
        for path in [
            "packages/reports-1.2.0.tar.gz",
            "reports_1.2.0+build.tar.gz",
            "a/b/c@sale.tar.gz",
        ] {
            assert!(
                resolve_archive("https://packages.example.com/team", path).is_ok(),
                "{path}"
            );
        }
        for path in [
            "",
            "/packages/reports.tar.gz",
            "https://elsewhere.example.com/reports.tar.gz",
            "//elsewhere.example.com/reports.tar.gz",
            "packages/../../reports.tar.gz",
            "packages/./reports.tar.gz",
            "packages//reports.tar.gz",
            "packages/reports.tar.gz/",
            "packages/%2e%2e/reports.tar.gz",
            "packages/%252e%252e/reports.tar.gz",
            "packages/repo%2frts.tar.gz",
            "packages/reports.tar.gz?x=1",
            "packages/reports.tar.gz#frag",
            "packages\\reports.tar.gz",
            "packages/ reports.tar.gz",
        ] {
            assert!(
                resolve_archive("https://packages.example.com/team", path).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn a_base_key_decides_when_two_spellings_name_one_index() {
        // An encoded unreserved byte names the same address.
        assert_eq!(
            base_key("https://packages.example.com/%7E"),
            base_key("https://packages.example.com/~")
        );
        // An escape keeps one case; a reserved byte stays an escape, because
        // the two need not name one path to the server.
        assert_eq!(
            base_key("https://packages.example.com/a%2fb"),
            base_key("https://packages.example.com/a%2Fb")
        );
        assert_ne!(
            base_key("https://packages.example.com/a%2Fb"),
            base_key("https://packages.example.com/a/b")
        );
        // A malformed escape is not one, so two of them stay distinct paths.
        assert_ne!(
            base_key("https://packages.example.com/team%zz"),
            base_key("https://packages.example.com/team%yy")
        );
        // A malformed escape stays apart from a valid escape that spells the
        // same following text.
        assert_ne!(
            base_key("https://packages.example.com/a%2%46b"),
            base_key("https://packages.example.com/a%2Fb")
        );
    }

    #[test]
    fn a_base_names_no_credentials_and_stays_within_its_length() {
        assert!(parse_base("https://user:secret@packages.example.com/team").is_err());
        assert!(parse_base("https://user@packages.example.com/team").is_err());
        // The operator's text is short, and the address a fetch and a record
        // hold is the percent-encoded one: the limit is on what is kept.
        let long = format!("https://packages.example.com/{}", "é".repeat(700));
        assert!(long.len() <= 2048);
        assert!(parse_base(&long).is_err());
    }

    #[test]
    fn a_base_names_a_path_that_an_archive_resolves_below() {
        let (text, address, path) = base_parts("https://packages.example.com/team/").unwrap();

        assert_eq!(text, "https://packages.example.com/team");
        assert_eq!(address.as_str(), "https://packages.example.com/team");
        assert_eq!(path, "/team");
    }
}
