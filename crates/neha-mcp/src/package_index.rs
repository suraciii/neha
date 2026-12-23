//! Operator-configured package indexes.
//!
//! A package index is one JSON document at `<base>/index.json` that lists the
//! packages an operator's registry offers. A version 1 entry names an archive
//! path and its digest; a version 2 entry names an archive or one inline MCP
//! server, and may carry an icon and a homepage. The Operator names the
//! Deployment's index base URLs in the Console or with `neha operator plugins`,
//! and a standalone Space reads them from `<home>/config.toml`.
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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures_util::StreamExt as _;
use futures_util::future::join_all;
use neha::time::Timestamp;
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::net::{apply_outbound_policy, endpoint_is_allowed, find_policy_error};
use crate::plugins::{
    AssetMediaType, MAX_HOMEPAGE_BYTES, MAX_PACKAGE_ASSET_BYTES, asset_media_type_of,
    check_http_server, digest, normalize_plugin_name, safe_homepage, safe_icon,
};

pub use neha::config::{MAX_INDEXES, base_key, parse_base};
/// The most bytes one index document may carry.
pub const MAX_INDEX_BYTES: u64 = 5 * 1024 * 1024;
/// The most bytes one package archive may carry.
pub const MAX_ARCHIVE_BYTES: u64 = 8 * 1024 * 1024;
/// The most bytes one package entry's icon may carry.
pub const MAX_ICON_BYTES: u64 = MAX_PACKAGE_ASSET_BYTES;
/// The most relative icons one index read fetches.
///
/// Entries past the budget keep their package and lose their icon: an icon is
/// display data, so a directory with many entries cannot make one read fetch
/// every image it names.
pub const MAX_ICON_FETCHES: usize = 32;
/// The most icon bytes one index read retains in all.
pub const MAX_ICON_TOTAL_BYTES: usize = 2 * 1024 * 1024;
/// The most relative icons one index read fetches at once.
const ICON_FETCH_CONCURRENCY: usize = 4;
/// How long one relative icon fetch may take.
///
/// An icon is display data: one slow icon server must not hold a browse page
/// open for the archive timeout of thirty seconds.
const ICON_TIMEOUT: Duration = Duration::from_secs(4);
/// How long the whole relative-icon stage may take.
///
/// Icons still unfetched when the budget runs out are skipped; the index
/// document itself still answers.
const ICON_STAGE_BUDGET: Duration = Duration::from_secs(10);
/// The most packages one index may name.
pub const MAX_INDEX_PACKAGES: usize = 500;
/// The most packages one browse page carries from every index together.
pub const MAX_BROWSE_PACKAGES: usize = 800;
/// How long a fetched index stays fresh.
pub const INDEX_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// The most bytes one package entry's name may carry.
pub const MAX_PACKAGE_NAME_BYTES: usize = 64;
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
/// The longest an entry's `icon` data URL may be: the base64 spelling of
/// [`MAX_ICON_BYTES`] behind the longest media type prefix.
const MAX_ICON_DATA_URL_BYTES: usize = 26 + (MAX_PACKAGE_ASSET_BYTES as usize).div_ceil(3) * 4;
/// The fields a version 2 package entry may carry.
const V2_ENTRY_FIELDS: [&str; 10] = [
    "name",
    "version",
    "description",
    "category",
    "keywords",
    "archive",
    "sha256",
    "mcp",
    "icon",
    "homepage",
];
/// The fields a version 2 entry's `mcp` object may carry.
const V2_MCP_FIELDS: [&str; 3] = ["url", "headers", "auth_required"];

/// The version of an index document that lists archives.
pub const INDEX_VERSION: u32 = 1;
/// The newest version of the index document this build reads: version 2 adds
/// inline MCP entries, entry icons, and homepages.
pub const MAX_INDEX_VERSION: u32 = 2;

/// How long one index or archive request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one index or archive connection may take to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Returns one base's normalized text, parsed address, and trimmed path.
fn base_parts(raw: &str) -> Result<(String, Url, String), String> {
    let text = parse_base(raw)?;
    let address =
        Url::parse(&text).map_err(|_| "is an https URL with no query or fragment".to_owned())?;
    let path = address.path().trim_end_matches('/').to_owned();
    Ok((text, address, path))
}

/// What one index document names.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexDocument {
    /// The document format: [`INDEX_VERSION`] or [`MAX_INDEX_VERSION`].
    pub version: u32,
    /// The packages the index offers, unique by name.
    pub packages: Vec<IndexPackage>,
}

/// The payload one package entry offers to install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexPayload {
    /// A `.tar.gz` archive below the index base.
    Archive {
        /// The `.tar.gz` path, relative to the base URL.
        archive: String,
        /// The SHA-256 of the archive's bytes, as lowercase hexadecimal.
        sha256: String,
    },
    /// One remote Streamable HTTP MCP server the Space synthesizes into a
    /// package when it installs the entry.
    Mcp(InlineMcpServer),
}

/// One inline MCP server a version 2 index entry names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineMcpServer {
    /// The server's endpoint URL.
    pub url: String,
    /// The visible headers the server configures, by name.
    pub headers: BTreeMap<String, String>,
    /// Whether the server's tools need a sign-in before they are usable.
    pub auth_required: bool,
}

/// One image an index entry resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexIcon {
    /// The image type the entry's data URL or file extension and bytes agree on.
    pub media_type: AssetMediaType,
    /// The image bytes, at most [`MAX_PACKAGE_ASSET_BYTES`].
    pub bytes: Vec<u8>,
}

impl IndexIcon {
    /// Returns the icon as the data URL a package page carries.
    #[must_use]
    pub fn data_url(&self) -> String {
        let mut url = String::with_capacity(32 + self.bytes.len().div_ceil(3) * 4);
        url.push_str("data:");
        url.push_str(self.media_type.as_str());
        url.push_str(";base64,");
        url.push_str(&BASE64_STANDARD.encode(&self.bytes));

        url
    }

    /// Returns the icon as the media type and bytes a synthesized package takes.
    #[must_use]
    pub fn asset(&self) -> (AssetMediaType, Vec<u8>) {
        (self.media_type, self.bytes.clone())
    }
}

/// Reads one base64 `data:image/...` icon URL the way an index entry's icon is
/// read: the bytes must be a safe image of the declared type and at most
/// [`MAX_ICON_BYTES`].
///
/// The Space uses this to read back the icon a URL preview answered, so the
/// installed bytes carry exactly the image the Admin reviewed.
#[must_use]
pub fn icon_data_url(text: &str) -> Option<IndexIcon> {
    let rest = text.strip_prefix("data:")?;
    parse_icon_data_url("the icon", text, rest).ok()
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
    /// What the entry offers to install.
    pub payload: IndexPayload,
    /// The icon the entry resolved, when it has a readable one.
    pub icon: Option<IndexIcon>,
    /// The relative icon path the entry names, until a fetch resolves it.
    icon_path: Option<String>,
    /// The homepage the entry names, when it names one.
    pub homepage: Option<String>,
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
/// A version 1 document keeps the first reader's closed schema; a version 2
/// document is read by its own closed schema below, where an entry names either
/// an archive or one inline MCP server and may carry an icon and a homepage.
/// The version is checked before the entries, and the entries are checked one
/// by one; the first defect is the reason the index is unavailable.
fn parse_document(bytes: &[u8]) -> Result<IndexDocument, String> {
    let document: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| "the index is not the JSON this build reads".to_owned())?;
    match document.get("version").and_then(serde_json::Value::as_u64) {
        Some(version) if version == u64::from(INDEX_VERSION) => parse_v1_document(bytes),
        Some(version) if version == u64::from(MAX_INDEX_VERSION) => parse_v2_document(&document),
        Some(version) => Err(format!(
            "the index names version {version}, and this Space reads versions {INDEX_VERSION} \
             and {MAX_INDEX_VERSION}"
        )),
        None => Err("the index is not the JSON this build reads".to_owned()),
    }
}

/// Reads one version 1 index document's bytes.
///
/// The document is closed: an unknown field anywhere refuses the whole index,
/// so a document written for a later format is not read as this one. The
/// version is checked before the entries, and the entries are checked one by
/// one; the first defect is the reason the index is unavailable.
fn parse_v1_document(bytes: &[u8]) -> Result<IndexDocument, String> {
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
            payload: IndexPayload::Archive {
                archive: package.archive,
                sha256: package.sha256,
            },
            icon: None,
            icon_path: None,
            homepage: None,
        });
    }

    Ok(IndexDocument {
        version: document.version,
        packages,
    })
}

/// Reads one version 2 index document.
///
/// The document is closed: an unknown field anywhere refuses the whole index,
/// and an entry that names both an archive and an inline MCP server, or
/// neither, is refused with its name or position in the reason. The entry
/// fields are checked by hand, not by a shared untagged shape, so a defect
/// names the entry and the field it is in.
fn parse_v2_document(document: &serde_json::Value) -> Result<IndexDocument, String> {
    let Some(fields) = document.as_object() else {
        return Err("the index is not a JSON object".to_owned());
    };
    for field in fields.keys() {
        if !matches!(field.as_str(), "version" | "packages") {
            return Err(format!(
                "the index names the unknown top-level field `{field}`"
            ));
        }
    }
    let Some(entries) = fields.get("packages").and_then(serde_json::Value::as_array) else {
        return Err("the index names no `packages` list".to_owned());
    };
    if entries.len() > MAX_INDEX_PACKAGES {
        return Err(format!(
            "the index names more than {MAX_INDEX_PACKAGES} packages"
        ));
    }
    let mut names = HashSet::with_capacity(entries.len());
    let mut packages = Vec::with_capacity(entries.len());
    for (position, entry) in entries.iter().enumerate() {
        let package = parse_v2_entry(position, entry)?;
        if !names.insert(package.name.clone()) {
            return Err(format!(
                "the index names the package `{}` more than once",
                package.name
            ));
        }
        packages.push(package);
    }

    Ok(IndexDocument {
        version: MAX_INDEX_VERSION,
        packages,
    })
}

/// Reads one version 2 package entry.
fn parse_v2_entry(position: usize, entry: &serde_json::Value) -> Result<IndexPackage, String> {
    let Some(fields) = entry.as_object() else {
        return Err(format!(
            "the index entry at position {position} is not a JSON object"
        ));
    };
    // A reason names the entry by its name when it is a readable package name,
    // and by its position otherwise.
    let label = match fields.get("name").and_then(serde_json::Value::as_str) {
        Some(name) if valid_package_name(name) => format!("the index entry `{name}`"),
        _ => format!("the index entry at position {position}"),
    };
    for field in fields.keys() {
        if !V2_ENTRY_FIELDS.contains(&field.as_str()) {
            return Err(format!("{label} has the unknown field `{field}`"));
        }
    }
    let name = match fields.get("name") {
        None => return Err(format!("{label} names no `name`")),
        Some(serde_json::Value::String(name)) if valid_package_name(name) => name.clone(),
        Some(serde_json::Value::String(_)) => {
            return Err(format!(
                "{label} has a name that is not 1 to {MAX_PACKAGE_NAME_BYTES} printable bytes"
            ));
        }
        Some(_) => return Err(format!("{label} has a name that is not text")),
    };
    let version = match v2_text(&label, fields, "version")? {
        None => None,
        Some("") => None,
        Some(text) if printable_at_most(text, MAX_PACKAGE_VERSION_BYTES) => Some(text.to_owned()),
        Some(_) => {
            return Err(format!(
                "{label} has a version that is at most {MAX_PACKAGE_VERSION_BYTES} printable \
                 bytes"
            ));
        }
    };
    let description = match v2_text(&label, fields, "description")? {
        None => None,
        Some("") => None,
        Some(text)
            if text.chars().count() <= MAX_PACKAGE_DESCRIPTION_CHARS
                && !text.chars().any(char::is_control) =>
        {
            Some(text.to_owned())
        }
        Some(_) => {
            return Err(format!(
                "{label} has a description that is at most {MAX_PACKAGE_DESCRIPTION_CHARS} \
                 characters of text"
            ));
        }
    };
    let category = match v2_text(&label, fields, "category")? {
        None => None,
        Some(text) if printable(text, MAX_PACKAGE_CATEGORY_BYTES) => Some(text.to_owned()),
        Some(_) => {
            return Err(format!(
                "{label} has a category that is at most {MAX_PACKAGE_CATEGORY_BYTES} printable \
                 bytes"
            ));
        }
    };
    let keywords = match fields.get("keywords") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(items)) => {
            if items.len() > MAX_PACKAGE_KEYWORDS
                || items.iter().any(|item| {
                    !item
                        .as_str()
                        .is_some_and(|word| printable(word, MAX_PACKAGE_KEYWORD_BYTES))
                })
            {
                return Err(format!(
                    "{label} has keywords that are at most {MAX_PACKAGE_KEYWORDS} entries of 1 \
                     to {MAX_PACKAGE_KEYWORD_BYTES} printable bytes"
                ));
            }
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        }
        Some(_) => {
            return Err(format!(
                "{label} has a `keywords` field that is not a list of text"
            ));
        }
    };
    // An entry names exactly one payload: an archive and its digest, or one
    // inline MCP server. Both or neither is refused, and the reason says which.
    let has_archive = fields.contains_key("archive");
    let has_sha256 = fields.contains_key("sha256");
    let has_mcp = fields.contains_key("mcp");
    let payload = match (has_archive || has_sha256, has_mcp) {
        (true, true) => {
            return Err(format!(
                "{label} names both an archive and an `mcp` server; an entry names one payload"
            ));
        }
        (false, false) => {
            return Err(format!(
                "{label} names neither an archive nor an `mcp` server"
            ));
        }
        (true, false) => {
            if !has_archive {
                return Err(format!("{label} names a `sha256` without an `archive`"));
            }
            if !has_sha256 {
                return Err(format!("{label} names an `archive` without its `sha256`"));
            }
            let archive = match v2_text(&label, fields, "archive")? {
                Some(archive) if valid_archive_path(archive) => archive.to_owned(),
                _ => {
                    return Err(format!(
                        "{label} has an archive path that is a package-relative path of 1 to \
                         {MAX_ARCHIVE_PATH_BYTES} bytes"
                    ));
                }
            };
            let sha256 = match v2_text(&label, fields, "sha256")? {
                Some(sha256) if valid_sha256(sha256) => sha256.to_owned(),
                _ => {
                    return Err(format!(
                        "{label} has a digest that is not 64 lowercase hexadecimal characters"
                    ));
                }
            };
            IndexPayload::Archive { archive, sha256 }
        }
        (false, true) => {
            let server = parse_v2_mcp(&label, fields.get("mcp"))?;
            // An inline MCP entry is synthesized into a plugin whose manifest
            // name must already equal its normalized spelling: browse keys the
            // package by this name, and preview/install refuse a different
            // spelling. Rejecting it here keeps the entry from appearing in
            // browse only to fail every install.
            match normalize_plugin_name(&name) {
                Ok(normalized) if normalized == name => {}
                Ok(normalized) => {
                    return Err(format!(
                        "{label} names an inline MCP package that must be written as `{normalized}`"
                    ));
                }
                Err(reason) => {
                    return Err(format!(
                        "{label} names an inline MCP package that cannot be synthesized: {reason}"
                    ));
                }
            }
            IndexPayload::Mcp(server)
        }
    };
    let icon = match v2_text(&label, fields, "icon")? {
        None => None,
        Some(text) => Some(parse_icon_spec(&label, text)?),
    };
    let (icon, icon_path) = match icon {
        None => (None, None),
        Some(IconSource::Inline(icon)) => (Some(icon), None),
        Some(IconSource::Path(path)) => (None, Some(path)),
    };
    let homepage = match v2_text(&label, fields, "homepage")? {
        None => None,
        Some("") => None,
        Some(text) if safe_homepage(text) => Some(text.to_owned()),
        Some(_) => {
            return Err(format!(
                "{label} has a homepage that is an http or https address of at most \
                 {MAX_HOMEPAGE_BYTES} printable bytes with no credentials"
            ));
        }
    };

    Ok(IndexPackage {
        name,
        version,
        description,
        category,
        keywords,
        payload,
        icon,
        icon_path,
        homepage,
    })
}

/// Reads one optional text field of a version 2 entry.
///
/// A missing field and JSON `null` both mean the entry declares no value. A
/// non-text value of any other type is refused.
fn v2_text<'a>(
    label: &str,
    fields: &'a serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<Option<&'a str>, String> {
    match fields.get(field) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("{label} has a `{field}` field that is not text")),
    }
}

/// Reads one version 2 entry's `mcp` object.
fn parse_v2_mcp(label: &str, value: Option<&serde_json::Value>) -> Result<InlineMcpServer, String> {
    let Some(fields) = value.and_then(serde_json::Value::as_object) else {
        return Err(format!("{label} has an `mcp` that is not a JSON object"));
    };
    for field in fields.keys() {
        if !V2_MCP_FIELDS.contains(&field.as_str()) {
            return Err(format!(
                "{label} has an `mcp` with the unknown field `{field}`"
            ));
        }
    }
    let url = match fields.get("url") {
        None => return Err(format!("{label} has an `mcp` that names no `url`")),
        Some(serde_json::Value::String(url)) => url.clone(),
        Some(_) => return Err(format!("{label} has an `mcp` whose `url` is not text")),
    };
    // The record rule is the one an MCP server is stored under, so an index
    // cannot name a URL the record would refuse.
    if !neha::record::McpServerAdded::valid_url(&url) {
        return Err(format!(
            "{label} has an `mcp` whose `url` is not an https address, or http on a loopback \
             address, with no user information, query string, or fragment"
        ));
    }
    let mut headers = BTreeMap::new();
    match fields.get("headers") {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Object(configured)) => {
            for (name, value) in configured {
                let Some(value) = value.as_str() else {
                    return Err(format!(
                        "{label} has an `mcp` header `{name}` that is not text"
                    ));
                };
                headers.insert(name.clone(), value.to_owned());
            }
        }
        Some(_) => {
            return Err(format!(
                "{label} has an `mcp` `headers` that is not a JSON object"
            ));
        }
    }
    let auth_required = match fields.get("auth_required") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(auth_required)) => *auth_required,
        Some(_) => {
            return Err(format!(
                "{label} has an `mcp` `auth_required` that is not a boolean"
            ));
        }
    };
    // The endpoint and headers follow the same rules a package's `mcp.json`
    // takes, so an index cannot name a server an install would refuse.
    check_http_server(&url, &headers)
        .map_err(|reason| format!("{label} has an `mcp` that {reason}"))?;

    Ok(InlineMcpServer {
        url,
        headers,
        auth_required,
    })
}

/// What one version 2 entry's `icon` field names before a fetch resolves it.
enum IconSource {
    /// The bytes the entry's data URL carries.
    Inline(IndexIcon),
    /// A path below the index base, to fetch when the index is read.
    Path(String),
}

/// Reads one version 2 entry's `icon` field.
fn parse_icon_spec(label: &str, text: &str) -> Result<IconSource, String> {
    if let Some(rest) = text.strip_prefix("data:") {
        return parse_icon_data_url(label, text, rest).map(IconSource::Inline);
    }
    if !valid_archive_path(text) {
        return Err(format!(
            "{label} has an `icon` that is not a data:image URL or a package-relative path of 1 \
             to {MAX_ARCHIVE_PATH_BYTES} bytes"
        ));
    }
    if asset_media_type_of(text).is_none() {
        return Err(format!(
            "{label} has an `icon` path that is not an SVG, PNG, JPEG, or WebP image"
        ));
    }

    Ok(IconSource::Path(text.to_owned()))
}

/// Reads one version 2 entry's `icon` data URL.
fn parse_icon_data_url(label: &str, text: &str, rest: &str) -> Result<IndexIcon, String> {
    let invalid = || {
        format!(
            "{label} has an `icon` data URL that is not a base64 data:image/(svg+xml|png|jpeg|\
             webp) image of at most {MAX_ICON_BYTES} bytes, or carries content the client refuses"
        )
    };
    if text.len() > MAX_ICON_DATA_URL_BYTES {
        return Err(invalid());
    }
    let Some((header, body)) = rest.split_once(',') else {
        return Err(invalid());
    };
    let Some(mime) = header.strip_suffix(";base64") else {
        return Err(invalid());
    };
    let Some(media_type) = AssetMediaType::from_mime(mime) else {
        return Err(invalid());
    };
    // The body is standard base64 only: whitespace, URL-safe characters, or a
    // second parameter are not this data URL's payload.
    if body.is_empty()
        || body
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')))
    {
        return Err(invalid());
    }
    let bytes = BASE64_STANDARD.decode(body).map_err(|_| invalid())?;
    if bytes.len() as u64 > MAX_ICON_BYTES || safe_icon(&bytes) != Some(media_type) {
        return Err(invalid());
    }

    Ok(IndexIcon { media_type, bytes })
}

/// Whether the text is one package name: 1 to 64 printable bytes.
pub fn valid_package_name(name: &str) -> bool {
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
    resolve_below_base(base, archive, "archive")
}

/// Resolves one package-relative path the index names under the index's base.
///
/// The answer keeps the base's scheme, host, and port — it is the base address
/// with one path appended — and its path stays at or below the base's. An
/// absolute address, a scheme-relative one, or a path component that leaves the
/// base is refused before any request is made.
fn resolve_below_base(base: &str, relative: &str, what: &str) -> Result<Url, String> {
    let (_, mut address, path) = base_parts(base)?;
    if !valid_archive_path(relative) {
        return Err(format!(
            "the {what} path is a package-relative path below the index's base URL"
        ));
    }
    address.set_path(&format!("{path}/{relative}"));
    address.set_query(None);
    address.set_fragment(None);
    // The base address is reused and only its path is replaced, so the
    // resolved address keeps the base's scheme, host, and port. The check is
    // repeated on the built path so a future join that normalizes a path
    // component cannot put the path above its base.
    let base_prefix = format!("{path}/");
    if !path.is_empty() && !address.path().starts_with(&base_prefix) {
        return Err(format!("the {what} path leaves the index's base URL"));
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
    security: crate::SecurityPolicy,
) -> Result<IndexDocument, String> {
    let (_, mut address, path) = base_parts(base)?;
    address.set_path(&format!("{path}/index.json"));
    let bytes = fetch_bytes(&address, MAX_INDEX_BYTES, "the index", security.clone()).await?;
    let mut document = parse_document(&bytes)?;
    resolve_icons(base, &mut document, security).await;

    Ok(document)
}

/// Reads every relative icon path the document names, best-effort.
///
/// A path is resolved below the index's base and fetched with the same policy,
/// limits, and no-redirect rule as the index itself; its bytes must be a safe
/// image of the type its extension names. A path that cannot be fetched or read
/// leaves the entry without an icon: an icon is display data, and one
/// unreadable image does not hide the index's packages.
///
/// Each icon has its own four-second timeout and the whole icon stage has a
/// ten-second budget: a slow icon server cannot hold the index response open
/// for minutes.
async fn resolve_icons(base: &str, document: &mut IndexDocument, security: crate::SecurityPolicy) {
    resolve_icons_within(base, document, security, ICON_TIMEOUT, ICON_STAGE_BUDGET).await;
}

/// Reads relative icons under one per-icon timeout and one stage budget.
///
/// The timeouts are parameters so tests can exercise a slow icon server
/// without waiting the production four and ten seconds.
async fn resolve_icons_within(
    base: &str,
    document: &mut IndexDocument,
    security: crate::SecurityPolicy,
    icon_timeout: Duration,
    stage_budget: Duration,
) {
    // Every relative icon path leaves the document before a request is made:
    // an entry past the fetch or byte budget keeps no path, so a later read
    // cannot fetch it either.
    let mut paths: Vec<(usize, String)> = Vec::new();
    for (position, package) in document.packages.iter_mut().enumerate() {
        if let Some(path) = package.icon_path.take()
            && paths.len() < MAX_ICON_FETCHES
        {
            paths.push((position, path));
        }
    }
    if paths.is_empty() {
        return;
    }
    let Ok(icon_client) = build_fetch_client(&security, icon_timeout) else {
        return;
    };
    let deadline = tokio::time::Instant::now() + stage_budget;
    let mut retained = 0_usize;
    for chunk in paths.chunks(ICON_FETCH_CONCURRENCY) {
        if retained >= MAX_ICON_TOTAL_BYTES {
            return;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return;
        }
        // An icon in the last chunk cannot outlive the stage budget: each
        // icon's timeout shrinks to whatever budget is left, and we do not wrap
        // `join_all` in an identical outer timeout that could race and discard
        // icons in the same chunk that already answered in time.
        let per_icon = icon_timeout.min(remaining);
        let answers = join_all(chunk.iter().map(|(_, path)| {
            let client = icon_client.clone();
            let security = security.clone();
            let base = base.to_owned();
            let path = path.clone();
            async move {
                tokio::time::timeout(per_icon, resolve_icon(&client, &base, &path, &security))
                    .await
                    .ok()
                    .flatten()
            }
        }))
        .await;
        for ((position, _), icon) in chunk.iter().zip(answers) {
            let Some(icon) = icon else {
                continue;
            };
            if retained.saturating_add(icon.bytes.len()) > MAX_ICON_TOTAL_BYTES {
                return;
            }
            retained += icon.bytes.len();
            document.packages[*position].icon = Some(icon);
        }
    }
}

/// Fetches and reads one relative icon below an index base.
async fn resolve_icon(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    security: &crate::SecurityPolicy,
) -> Option<IndexIcon> {
    let media_type = asset_media_type_of(path)?;
    let address = resolve_below_base(base, path, "icon").ok()?;
    let bytes = fetch_bytes_with_client(client, &address, MAX_ICON_BYTES, "the icon", security)
        .await
        .ok()?;
    (safe_icon(&bytes) == Some(media_type)).then_some(IndexIcon { media_type, bytes })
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
    security: crate::SecurityPolicy,
) -> Result<Vec<u8>, String> {
    let bytes = fetch_bytes(address, MAX_ARCHIVE_BYTES, "the archive", security).await?;
    if hex(&Sha256::digest(&bytes)) != expected_sha256 {
        return Err("the archive does not match the index's digest".to_owned());
    }

    Ok(bytes)
}

/// Builds one index HTTP client obeying the deployment's outbound policy.
fn build_fetch_client(
    security: &crate::SecurityPolicy,
    timeout: Duration,
) -> Result<reqwest::Client, reqwest::Error> {
    let builder = reqwest::Client::builder()
        .connect_timeout(timeout.min(CONNECT_TIMEOUT))
        .timeout(timeout)
        // Ambient proxy environment variables never steer an index fetch; the
        // deployment's configured proxy is applied below.
        .no_proxy()
        // An index names exact addresses, and a redirect would move the request
        // outside the base the caller checked.
        .redirect(reqwest::redirect::Policy::none());
    apply_outbound_policy(builder, security, false).and_then(reqwest::ClientBuilder::build)
}

/// Fetches one URL with the limits every index request shares.
async fn fetch_bytes(
    address: &Url,
    limit: u64,
    what: &str,
    security: crate::SecurityPolicy,
) -> Result<Vec<u8>, String> {
    let client = build_fetch_client(&security, REQUEST_TIMEOUT)
        .map_err(|_| format!("{what} fetch client could not be built"))?;
    fetch_bytes_with_client(&client, address, limit, what, &security).await
}

/// Fetches one URL using a prepared client and the deployment's outbound policy.
async fn fetch_bytes_with_client(
    client: &reqwest::Client,
    address: &Url,
    limit: u64,
    what: &str,
    security: &crate::SecurityPolicy,
) -> Result<Vec<u8>, String> {
    // reqwest connects IP literals without calling the DNS resolver.
    if !endpoint_is_allowed(security, address.host_str().unwrap_or_default(), false) {
        return Err(format!("{what} names an address the Space will not reach"));
    }
    let response = client.get(address.clone()).send().await.map_err(|error| {
        if find_policy_error(&error).is_some() {
            format!("{what} names an address the Space will not reach")
        } else {
            format!("{what} could not be fetched: {}", fetch_reason(&error))
        }
    })?;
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
        security: crate::SecurityPolicy,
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

pub use neha::plugin::{IndexEntryView, PackageBrowseView, PackageIndexView};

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
/// update, and a same-version external content change is not an update. A
/// built-in official entry instead reports the current Neha release version
/// and claims an update when its embedded content digest changed and the
/// installed version is not newer than this release.
///
/// The built-in directory is identified by its own URI and reports
/// `trusted: false`; a configured index reports `trusted: true` when its
/// normalized base is one of `trusted_indexes`, whether or not the fetch
/// answered. A version 2 entry's icon is the icon its index resolved, as a
/// data URL; a version 1 entry and a version 2 entry without an icon carry
/// none.
#[allow(clippy::too_many_arguments)]
pub async fn browse(
    indexes: &[String],
    trusted_indexes: &[String],
    cache: &PackageIndexCache,
    installed: &[InstalledPackage],
    builtin: bool,
    hidden_builtins: &[String],
    refresh: bool,
    security: crate::SecurityPolicy,
) -> PackageBrowseView {
    let answers = join_all(indexes.iter().map(|base| {
        let security = security.clone();
        async move {
            let answer = cache.document(base, refresh, security).await;

            (base.clone(), answer)
        }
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
            trusted: false,
        });
        for package in crate::builtin_plugins::entries() {
            if hidden_builtins.iter().any(|hidden| hidden == package.name) {
                continue;
            }
            if packages.len() >= MAX_BROWSE_PACKAGES {
                truncated = true;
                break;
            }
            let held = installed.iter().find(|held| held.name == package.name);
            let update_available = held.is_some_and(|held| {
                held.source_identity.as_deref() == Some(crate::builtin_plugins::OFFICIAL)
                    && builtin_digest(package.name).is_some_and(|digest| {
                        builtin_update_needed(
                            digest,
                            Some(crate::builtin_plugins::VERSION),
                            &held.digest,
                            held.version.as_deref(),
                        )
                    })
            });
            packages.push(IndexEntryView {
                index: position,
                name: package.name.to_owned(),
                version: Some(crate::builtin_plugins::VERSION.to_owned()),
                description: Some(package.description.to_owned()),
                category: Some(package.category.to_owned()),
                keywords: package
                    .keywords
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect(),
                installed: held.is_some(),
                // A Skill-only package carries no icon; Browse shows none
                // rather than an empty data URL.
                icon: (!package.icon.is_empty()).then(|| package.icon.to_owned()),
                installed_version: held.and_then(|held| held.version.clone()),
                update_available,
            });
        }
        position += 1;
    }
    for (base, answer) in answers {
        let trusted = is_trusted(&base, trusted_indexes);
        match answer {
            Ok((document, fetched_at)) => {
                let source_identity = crate::plugins::index_source_identity(&base);
                views.push(PackageIndexView {
                    url: base,
                    state: "ready".to_owned(),
                    error: None,
                    fetched_at,
                    trusted,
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
                        icon: package.icon.as_ref().map(IndexIcon::data_url),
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
                trusted,
            }),
        }
        position += 1;
    }

    PackageBrowseView {
        indexes: views,
        packages,
        truncated,
        // The browse reader knows nothing of a Deployment's directory policy;
        // the command fills both fields from its one snapshot.
        public_directory_kind: None,
        allow_custom_mcp_urls: true,
    }
}

/// Whether a configured index base is one the Operator marked trusted.
///
/// Both are compared by the normalized key the configuration uses, so two
/// spellings of one base answer the same.
fn is_trusted(base: &str, trusted_indexes: &[String]) -> bool {
    let key = base_key(base);
    trusted_indexes
        .iter()
        .any(|trusted| base_key(trusted) == key)
}

/// Whether both versions parse as SemVer and the offered one is newer.
pub fn newer_version(offered: Option<&str>, current: Option<&str>) -> bool {
    match (
        offered.and_then(|version| semver::Version::parse(version).ok()),
        current.and_then(|version| semver::Version::parse(version).ok()),
    ) {
        (Some(offered), Some(current)) => offered.cmp_precedence(&current).is_gt(),
        _ => false,
    }
}

/// Returns whether one built-in official package update should apply.
///
/// A built-in package ships inside the Neha binary and carries no version of
/// its own: its content digest decides whether an installed copy is stale.
/// The Neha release version stamps the record and is monotonic, so an older
/// binary refuses to move a Space back to an older built-in package while a
/// cluster rolls between releases; an equal version (a development build)
/// still syncs on a changed digest.
#[must_use]
pub fn builtin_update_needed(
    offered_digest: &str,
    offered_version: Option<&str>,
    installed_digest: &str,
    installed_version: Option<&str>,
) -> bool {
    offered_digest != installed_digest && !newer_version(installed_version, offered_version)
}

/// Returns the content digest of one built-in official package.
///
/// The embedded bytes never change while this binary runs, so each digest is
/// computed once across every browse and startup synchronization.
#[must_use]
pub fn builtin_digest(name: &str) -> Option<&'static str> {
    static DIGESTS: LazyLock<BTreeMap<&'static str, String>> = LazyLock::new(|| {
        crate::builtin_plugins::entries()
            .iter()
            .map(|package| {
                (
                    package.name,
                    digest(&crate::builtin_plugins::files(package)),
                )
            })
            .collect()
    });

    DIGESTS.get(name).map(String::as_str)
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
