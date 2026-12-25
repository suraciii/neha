//! Client application downloads: the wire contract a Deployment publishes so
//! the browser client can offer the desktop and Android builds, plus the one
//! authoritative filename and version contract those builds use.
//!
//! Both the Control Plane (`GET /api/host/config`) and a Space
//! (`GET /api/space/bootstrap`) report the same [`ClientDownloadsConfig`], so a
//! browser tab on a Space subdomain offers exactly what the Console offers.
//!
//! The release pipeline names one immutable, version-stamped asset per platform
//! slot. Nothing here copies an asset under an unversioned alias: a stale CDN
//! copy or a Beta channel's missing `releases/latest` can never be served as
//! another version's build.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::config::ConfigError;

/// The official releases page, which lists every channel and version.
pub const RELEASES_PAGE_URL: &str = "https://github.com/suraciii/neha/releases";

/// The official release download prefix; `{version}` is a [`CalVer`] spelling.
const RELEASE_DOWNLOAD_PREFIX: &str = "https://github.com/suraciii/neha/releases/download/v";

/// The largest Beta number the release pipeline accepts, matching
/// `scripts/android_release.py`. A Beta above it has no Android versionCode.
const MAX_BETA: u32 = 98;

/// The largest release number one month accepts, matching the release script.
const MAX_RELEASE: u32 = 999;

/// A platform slot a client installer can fill.
///
/// The variants are the slots the release pipeline builds. A slot with no asset
/// in the distribution is simply absent from [`ClientDownloadsConfig`], so the
/// browser client never offers a download that cannot complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum ClientDownloadPlatform {
    /// The Apple Silicon macOS installer.
    MacosArm64,
    /// The Intel macOS installer.
    MacosX64,
    /// The x86-64 Windows installer.
    WindowsX64,
    /// The Android package.
    Android,
}

impl ClientDownloadPlatform {
    /// Every slot in the stable order the distribution reports them.
    pub const ALL: [Self; 4] = [
        Self::MacosArm64,
        Self::MacosX64,
        Self::WindowsX64,
        Self::Android,
    ];

    /// Returns the short slug the stable redirect route and the Operator's
    /// platform filter use.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::MacosArm64 => "macos-arm64",
            Self::MacosX64 => "macos-x64",
            Self::WindowsX64 => "windows-x64",
            Self::Android => "android",
        }
    }

    /// Reads one short slug.
    #[must_use]
    pub fn from_slug(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|slot| slot.slug() == value)
    }

    /// Returns the immutable asset filename for one version.
    #[must_use]
    pub fn filename(self, version: &str) -> String {
        match self {
            Self::MacosArm64 => format!("Neha-{version}-mac-arm64.dmg"),
            Self::MacosX64 => format!("Neha-{version}-mac-x64.dmg"),
            Self::WindowsX64 => format!("Neha-Setup-{version}.exe"),
            Self::Android => format!("Neha-{version}-release.apk"),
        }
    }

    /// Returns the platform and version an exact asset filename names.
    ///
    /// The match is exact: a stray suffix or a prefixed alias is not an asset.
    #[must_use]
    pub fn from_filename(filename: &str) -> Option<(Self, String)> {
        for slot in Self::ALL {
            let Some((prefix, suffix)) = slot.filename_parts() else {
                continue;
            };
            let Some(rest) = filename.strip_prefix(prefix) else {
                continue;
            };
            let Some(version) = rest.strip_suffix(suffix) else {
                continue;
            };
            if CalVer::from_str(version).is_ok() {
                return Some((slot, version.to_owned()));
            }
        }
        None
    }

    /// The literal prefix and suffix one slot's filename puts around the version.
    const fn filename_parts(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::MacosArm64 => Some(("Neha-", "-mac-arm64.dmg")),
            Self::MacosX64 => Some(("Neha-", "-mac-x64.dmg")),
            Self::WindowsX64 => Some(("Neha-Setup-", ".exe")),
            Self::Android => Some(("Neha-", "-release.apk")),
        }
    }

    /// The response media type an installer download reports.
    #[must_use]
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Android => "application/vnd.android.package-archive",
            Self::MacosArm64 | Self::MacosX64 | Self::WindowsX64 => "application/octet-stream",
        }
    }
}

/// Where a Deployment's client installers come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum ClientDownloadSource {
    /// The Control Plane serves the files from its own origin (`/downloads/...`).
    Hosted,
    /// The Operator configured an external HTTPS mirror or CDN base URL.
    Mirror,
    /// Official GitHub Releases, version-matched on a release build.
    Official,
    /// A forward-compatible placeholder for an older reader meeting a future
    /// source, which then offers the official releases page instead.
    #[default]
    #[serde(other)]
    Unknown,
}

impl ClientDownloadSource {
    /// Returns the canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hosted => "hosted",
            Self::Mirror => "mirror",
            Self::Official => "official",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for ClientDownloadSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The client installers one Deployment offers, as the browser client reads them.
///
/// Every field except `source` is optional, so a deployment that distributes one
/// platform says so, and an N-1 client decodes a newer server without failing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ClientDownloadsConfig {
    /// Where the files come from.
    pub source: ClientDownloadSource,
    /// The client version the links name, when the deployment knows one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
    /// The releases page a browser opens when no direct link is offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub releases_url: Option<String>,
    /// The Apple Silicon macOS installer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub macos_arm64: Option<String>,
    /// The Intel macOS installer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub macos_x64: Option<String>,
    /// The x86-64 Windows installer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub windows_x64: Option<String>,
    /// The Android package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub android_apk: Option<String>,
    /// The compact redirect a phone QR code encodes, so the encoded address
    /// never goes stale. Absent when the only reachable origin is loopback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub android_qr_url: Option<String>,
}

impl ClientDownloadsConfig {
    /// Sets the link for one platform slot.
    pub fn set_platform(&mut self, slot: ClientDownloadPlatform, url: String) {
        match slot {
            ClientDownloadPlatform::MacosArm64 => self.macos_arm64 = Some(url),
            ClientDownloadPlatform::MacosX64 => self.macos_x64 = Some(url),
            ClientDownloadPlatform::WindowsX64 => self.windows_x64 = Some(url),
            ClientDownloadPlatform::Android => self.android_apk = Some(url),
        }
    }

    /// Returns the link for one platform slot, when the deployment offers it.
    #[must_use]
    pub fn platform(&self, slot: ClientDownloadPlatform) -> Option<&str> {
        let slot = match slot {
            ClientDownloadPlatform::MacosArm64 => &self.macos_arm64,
            ClientDownloadPlatform::MacosX64 => &self.macos_x64,
            ClientDownloadPlatform::WindowsX64 => &self.windows_x64,
            ClientDownloadPlatform::Android => &self.android_apk,
        };
        slot.as_deref()
    }

    /// Returns the slots that carry a link, in the canonical order.
    #[must_use]
    pub fn available_platforms(&self) -> Vec<ClientDownloadPlatform> {
        ClientDownloadPlatform::ALL
            .into_iter()
            .filter(|slot| self.platform(*slot).is_some())
            .collect()
    }

    /// Returns whether this deployment offers at least one native installer.
    #[must_use]
    pub fn has_native_download(&self) -> bool {
        !self.available_platforms().is_empty()
    }

    /// Returns the official release asset link for one version and slot.
    #[must_use]
    pub fn official_link(version: &str, slot: ClientDownloadPlatform) -> String {
        format!(
            "{RELEASE_DOWNLOAD_PREFIX}{version}/{}",
            slot.filename(version)
        )
    }

    /// Returns the official release page for one version.
    #[must_use]
    pub fn official_release_url(version: &str) -> String {
        format!("https://github.com/suraciii/neha/releases/tag/v{version}")
    }
}

/// The read-only distribution status the Console shows an Operator.
///
/// It names no host path: the Console renders what is being distributed, never
/// where a Cluster Pod or a host keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ClientDownloadsStatus {
    /// Where the files come from, or [`ClientDownloadSource::Unknown`] when the
    /// Operator turned native downloads off.
    pub source: ClientDownloadSource,
    /// Whether the Operator turned native downloads off.
    pub disabled: bool,
    /// The version the deployment distributes, when it knows one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
    /// The platform slots the deployment can actually serve.
    #[serde(default)]
    pub platforms: Vec<ClientDownloadPlatform>,
}

/// A canonical CalVer release version, `YYYY.M.N` or `YYYY.M.N-beta.K`.
///
/// The order is [`CalVer::order_key`], not the field order: a derived `Ord`
/// would compare `beta: Option<u32>` and so place every Beta after the Stable
/// of the same version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalVer {
    year: u32,
    month: u32,
    release: u32,
    beta: Option<u32>,
}

impl CalVer {
    /// The release year.
    #[must_use]
    pub const fn year(&self) -> u32 {
        self.year
    }

    /// The release month.
    #[must_use]
    pub const fn month(&self) -> u32 {
        self.month
    }

    /// The release number within its month.
    #[must_use]
    pub const fn release(&self) -> u32 {
        self.release
    }

    /// The Beta number, or `None` for a Stable version.
    #[must_use]
    pub const fn beta(&self) -> Option<u32> {
        self.beta
    }

    /// Returns the total order the distribution uses to pick the newest asset:
    /// `2026.12.2 < 2026.12.10`, and every Beta of a version sorts before the
    /// Stable of that same version.
    #[must_use]
    pub const fn order_key(self) -> (u32, u32, u32, u8, u32) {
        let rank = match self.beta {
            Some(beta) => (0, beta),
            None => (1, 0),
        };
        (self.year, self.month, self.release, rank.0, rank.1)
    }

    /// Returns whether this is a Beta version.
    #[must_use]
    pub const fn is_beta(self) -> bool {
        self.beta.is_some()
    }

    /// Returns the newest version in an iterator, or `None` when it is empty.
    #[must_use]
    pub fn newest<'a>(versions: impl IntoIterator<Item = &'a str>) -> Option<CalVer> {
        versions
            .into_iter()
            .filter_map(|version| CalVer::from_str(version).ok())
            .max_by_key(|version| version.order_key())
    }
}

impl PartialOrd for CalVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CalVer {
    /// Compares by [`Self::order_key`]. The key names every field, so two
    /// versions compare equal exactly when they are equal under `PartialEq`.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order_key().cmp(&other.order_key())
    }
}

impl FromStr for CalVer {
    type Err = ConfigError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.is_empty() {
            return Err(ConfigError::Invalid(
                "a release version must not be empty".to_owned(),
            ));
        }
        let (body, beta) = match value.split_once("-beta.") {
            Some((body, beta)) => (body, Some(beta)),
            None => {
                if value.contains('-') {
                    return Err(ConfigError::Invalid(format!(
                        "{value:?} is not a release version; use YYYY.M.N or YYYY.M.N-beta.K"
                    )));
                }
                (value, None)
            }
        };
        let mut parts = body.split('.');
        let (Some(year), Some(month), Some(release), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(ConfigError::Invalid(format!(
                "{value:?} is not a release version; use YYYY.M.N or YYYY.M.N-beta.K"
            )));
        };
        let year = parse_component(value, year, "year", 2026, u32::MAX)?;
        let month = parse_component(value, month, "month", 1, 12)?;
        let release = parse_component(value, release, "release", 0, MAX_RELEASE)?;
        let beta = match beta {
            Some(beta) => Some(parse_component(value, beta, "beta", 1, MAX_BETA)?),
            None => None,
        };
        Ok(Self {
            year,
            month,
            release,
            beta,
        })
    }
}

impl fmt::Display for CalVer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.beta {
            Some(beta) => write!(
                formatter,
                "{}.{}.{}-beta.{beta}",
                self.year, self.month, self.release
            ),
            None => write!(formatter, "{}.{}.{}", self.year, self.month, self.release),
        }
    }
}

/// Reads one decimal component, refusing leading zeros and out-of-range values.
fn parse_component(
    whole: &str,
    component: &str,
    label: &str,
    minimum: u32,
    maximum: u32,
) -> Result<u32, ConfigError> {
    let invalid = || {
        ConfigError::Invalid(format!(
            "{whole:?} is not a release version; its {label} must be {minimum} to {maximum} \
             with no leading zeros"
        ))
    };
    if component.is_empty() || !component.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    if component.len() > 1 && component.starts_with('0') {
        return Err(invalid());
    }
    let value = component.parse::<u32>().map_err(|_| invalid())?;
    if value < minimum || value > maximum {
        return Err(invalid());
    }
    Ok(value)
}

/// How a Deployment distributes its client installers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientDownloadsPlan {
    /// Every native installer and every release link is hidden; the browser
    /// client still explains how to install the web app.
    Off,
    /// The Control Plane serves the installer files from this directory on its
    /// own origin.
    Hosted { dir: PathBuf },
    /// The installers live under this external HTTPS base URL.
    Mirror {
        base_url: String,
        version: String,
        platforms: Vec<ClientDownloadPlatform>,
    },
    /// The official GitHub Releases host the installers.
    Official {
        /// The version to link when this is a release build; `None` on a
        /// development build, where only the releases page is offered.
        version: Option<String>,
    },
}

impl ClientDownloadsPlan {
    /// The deployment's source label, for the Console's read-only status.
    #[must_use]
    pub const fn source(&self) -> ClientDownloadSource {
        match self {
            Self::Off => ClientDownloadSource::Unknown,
            Self::Hosted { .. } => ClientDownloadSource::Hosted,
            Self::Mirror { .. } => ClientDownloadSource::Mirror,
            Self::Official { .. } => ClientDownloadSource::Official,
        }
    }

    /// Returns whether this plan hides every native download.
    #[must_use]
    pub const fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }
}

/// The environment a [`ClientDownloadsPlan`] is resolved from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientDownloadsEnv {
    /// `NEHA_CLIENT_DOWNLOADS_MODE`; only `off` is accepted.
    pub mode: Option<String>,
    /// `NEHA_CLIENT_DOWNLOADS_DIR`.
    pub dir: Option<String>,
    /// `NEHA_CLIENT_DOWNLOADS_BASE_URL`.
    pub base_url: Option<String>,
    /// `NEHA_CLIENT_DOWNLOADS_VERSION`.
    pub version: Option<String>,
    /// `NEHA_CLIENT_DOWNLOADS_PLATFORMS`.
    pub platforms: Option<String>,
}

/// The facts a plan resolution needs from the running Deployment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientDownloadsFacts {
    /// Whether this is a Cluster deployment, which owns no local volumes.
    pub cluster: bool,
    /// The version this build links on the official source, absent on a
    /// development build that has no published release.
    pub official_version: Option<&'static str>,
}

impl ClientDownloadsEnv {
    /// Reads the five variables; a blank value counts as unset.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the five variables through a caller-supplied lookup.
    #[doc(hidden)]
    #[must_use]
    pub fn from_lookup(mut lookup: impl FnMut(&str) -> Option<String>) -> Self {
        let mut text = |name: &str| {
            lookup(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        Self {
            mode: text("NEHA_CLIENT_DOWNLOADS_MODE"),
            dir: text("NEHA_CLIENT_DOWNLOADS_DIR"),
            base_url: text("NEHA_CLIENT_DOWNLOADS_BASE_URL"),
            version: text("NEHA_CLIENT_DOWNLOADS_VERSION"),
            platforms: text("NEHA_CLIENT_DOWNLOADS_PLATFORMS"),
        }
    }
}

/// Resolves one deployment's distribution plan, refusing every ambiguous or
/// unsafe combination instead of guessing.
///
/// # Errors
///
/// Refuses an unknown mode, a directory and a base URL together, a directory on
/// a Cluster deployment, a malformed base URL or override version, a platform
/// list naming an unknown slot, and an override version or platform list
/// beside any source but a mirror, where nothing would read it.
pub fn resolve_plan(
    env: &ClientDownloadsEnv,
    facts: ClientDownloadsFacts,
) -> Result<ClientDownloadsPlan, ConfigError> {
    let off = match env.mode.as_deref() {
        None => false,
        Some(mode) if mode.eq_ignore_ascii_case("off") => true,
        Some(mode) => {
            return Err(ConfigError::Invalid(format!(
                "NEHA_CLIENT_DOWNLOADS_MODE must be \"off\"; got {mode:?}"
            )));
        }
    };
    if off {
        if env.dir.is_some() || env.base_url.is_some() {
            return Err(ConfigError::Invalid(
                "NEHA_CLIENT_DOWNLOADS_MODE=off cannot be combined with \
                 NEHA_CLIENT_DOWNLOADS_DIR or NEHA_CLIENT_DOWNLOADS_BASE_URL"
                    .to_owned(),
            ));
        }
        refuse_mirror_overrides(env, "NEHA_CLIENT_DOWNLOADS_MODE=off")?;
        return Ok(ClientDownloadsPlan::Off);
    }
    if env.dir.is_some() && env.base_url.is_some() {
        return Err(ConfigError::Invalid(
            "set NEHA_CLIENT_DOWNLOADS_DIR or NEHA_CLIENT_DOWNLOADS_BASE_URL, not both".to_owned(),
        ));
    }
    if let Some(dir) = &env.dir {
        refuse_mirror_overrides(env, "NEHA_CLIENT_DOWNLOADS_DIR")?;
        if facts.cluster {
            return Err(ConfigError::Invalid(
                "a Cluster deployment owns no local volumes; use \
                 NEHA_CLIENT_DOWNLOADS_BASE_URL, the official releases, or \
                 NEHA_CLIENT_DOWNLOADS_MODE=off"
                    .to_owned(),
            ));
        }
        let dir = PathBuf::from(dir);
        if !dir.is_dir() {
            return Err(ConfigError::Invalid(format!(
                "NEHA_CLIENT_DOWNLOADS_DIR {} is not a directory",
                dir.display()
            )));
        }
        // A directory this process cannot list would start the deployment with
        // a silently empty distribution, so it is refused at startup instead.
        if let Err(error) = std::fs::read_dir(&dir) {
            return Err(ConfigError::Invalid(format!(
                "NEHA_CLIENT_DOWNLOADS_DIR {} cannot be read: {error}",
                dir.display()
            )));
        }
        return Ok(ClientDownloadsPlan::Hosted { dir });
    }
    if let Some(base_url) = &env.base_url {
        let base_url = validate_mirror_base_url(base_url)?;
        let version = match &env.version {
            Some(version) => CalVer::from_str(version).map(|calver| calver.to_string())?,
            None => match facts.official_version {
                Some(version) => version.to_owned(),
                None => {
                    return Err(ConfigError::Invalid(
                        "NEHA_CLIENT_DOWNLOADS_VERSION is required with \
                         NEHA_CLIENT_DOWNLOADS_BASE_URL on a build that has no release version"
                            .to_owned(),
                    ));
                }
            },
        };
        let platforms = match &env.platforms {
            Some(list) => parse_platforms(list)?,
            None => ClientDownloadPlatform::ALL.to_vec(),
        };
        return Ok(ClientDownloadsPlan::Mirror {
            base_url,
            version,
            platforms,
        });
    }
    if env.version.is_some() || env.platforms.is_some() {
        return Err(ConfigError::Invalid(
            "NEHA_CLIENT_DOWNLOADS_VERSION and NEHA_CLIENT_DOWNLOADS_PLATFORMS need \
             NEHA_CLIENT_DOWNLOADS_BASE_URL"
                .to_owned(),
        ));
    }
    match facts.official_version {
        Some(version) => Ok(ClientDownloadsPlan::Official {
            version: Some(version.to_owned()),
        }),
        None => Ok(ClientDownloadsPlan::Official { version: None }),
    }
}

/// Refuses the two variables only a mirror reads when `setting` is the source
/// instead, so a value nothing would read fails the deployment at startup
/// rather than being ignored in silence.
fn refuse_mirror_overrides(env: &ClientDownloadsEnv, setting: &str) -> Result<(), ConfigError> {
    if env.version.is_some() || env.platforms.is_some() {
        return Err(ConfigError::Invalid(format!(
            "NEHA_CLIENT_DOWNLOADS_VERSION and NEHA_CLIENT_DOWNLOADS_PLATFORMS apply only with \
             NEHA_CLIENT_DOWNLOADS_BASE_URL, not with {setting}"
        )));
    }
    Ok(())
}

/// Reads one comma-separated platform list.
///
/// # Errors
///
/// Refuses an empty list, an unknown slug, and a repeated slot.
pub fn parse_platforms(list: &str) -> Result<Vec<ClientDownloadPlatform>, ConfigError> {
    let mut platforms: Vec<ClientDownloadPlatform> = Vec::new();
    for slug in list.split(',') {
        let slug = slug.trim();
        if slug.is_empty() {
            continue;
        }
        let Some(slot) = ClientDownloadPlatform::from_slug(slug) else {
            return Err(ConfigError::Invalid(format!(
                "NEHA_CLIENT_DOWNLOADS_PLATFORMS names an unknown platform {slug:?}; \
                 use macos-arm64, macos-x64, windows-x64, or android"
            )));
        };
        if platforms.contains(&slot) {
            return Err(ConfigError::Invalid(format!(
                "NEHA_CLIENT_DOWNLOADS_PLATFORMS names {slug:?} twice"
            )));
        }
        platforms.push(slot);
    }
    if platforms.is_empty() {
        return Err(ConfigError::Invalid(
            "NEHA_CLIENT_DOWNLOADS_PLATFORMS must name at least one platform".to_owned(),
        ));
    }
    platforms.sort();
    Ok(platforms)
}

/// Validates one mirror base URL and returns it without a trailing slash.
///
/// Only `https://` without userinfo, query, or fragment is accepted, plus a
/// plain `http://` loopback origin for a local development deployment.
///
/// # Errors
///
/// Refuses a control character, a non-UTF-8 or unparsable URL, another scheme,
/// userinfo, a query, a fragment, a missing host, and plain HTTP to a host that
/// is not loopback.
pub fn validate_mirror_base_url(raw: &str) -> Result<String, ConfigError> {
    let value = raw.trim();
    let invalid = |reason: &str| {
        ConfigError::Invalid(format!(
            "NEHA_CLIENT_DOWNLOADS_BASE_URL {reason}; use one https:// base URL such as \
             https://dl.example.com/neha"
        ))
    };
    if value.is_empty() {
        return Err(invalid("must not be empty"));
    }
    if value.chars().any(char::is_control) {
        return Err(invalid("must not contain control characters"));
    }
    let parsed =
        url::Url::parse(value).map_err(|_| invalid("must be one absolute https:// base URL"))?;
    let loopback = match parsed.host() {
        Some(url::Host::Domain(domain)) => {
            domain.eq_ignore_ascii_case("localhost") || domain.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => return Err(invalid("must name a host")),
    };
    match parsed.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err(invalid("must be an https:// base URL")),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid("must not contain userinfo"));
    }
    if parsed.query().is_some() {
        return Err(invalid("must not contain a query"));
    }
    if parsed.fragment().is_some() {
        return Err(invalid("must not contain a fragment"));
    }
    let trimmed = parsed.as_str().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(invalid("must name a path below the host"));
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{
        CalVer, ClientDownloadPlatform, ClientDownloadSource, ClientDownloadsConfig,
        ClientDownloadsEnv, ClientDownloadsFacts, ClientDownloadsPlan, parse_platforms,
        resolve_plan, validate_mirror_base_url,
    };
    use std::cmp::Ordering;
    use std::path::PathBuf;
    use std::str::FromStr;

    use crate::config::ConfigError;

    #[test]
    fn the_asset_filename_contract_round_trips_every_slot() {
        for version in ["2026.12.1", "2026.12.0-beta.2", "2027.1.10"] {
            for slot in ClientDownloadPlatform::ALL {
                let filename = slot.filename(version);
                assert_eq!(
                    ClientDownloadPlatform::from_filename(&filename),
                    Some((slot, version.to_owned())),
                    "{filename} must name {slot:?} at {version}"
                );
            }
        }
        assert_eq!(
            ClientDownloadPlatform::MacosArm64.filename("2026.12.1"),
            "Neha-2026.12.1-mac-arm64.dmg"
        );
        assert_eq!(
            ClientDownloadPlatform::WindowsX64.filename("2026.12.1"),
            "Neha-Setup-2026.12.1.exe"
        );
        assert_eq!(
            ClientDownloadPlatform::Android.filename("2026.12.0-beta.2"),
            "Neha-2026.12.0-beta.2-release.apk"
        );
    }

    #[test]
    fn only_an_exact_version_stamped_asset_name_is_an_asset() {
        for filename in [
            "Neha-mac-arm64.dmg",
            "Neha-2026.12.1-mac-arm64.dmg.part",
            "Neha-latest-mac-arm64.dmg",
            "neha-2026.12.1-mac-arm64.dmg",
            "Neha-Setup-2026.12.1.exe.blockmap",
            "manifest.json",
            "manifest.json.sig",
            "latest-mac.yml",
            "Neha-.dmg",
            "Neha-2026.13.1-mac-arm64.dmg",
            "Neha-2026.12.01-mac-arm64.dmg",
            "Neha-2026.12.1-beta.0-release.apk",
            "../Neha-2026.12.1-mac-arm64.dmg",
        ] {
            assert_eq!(
                ClientDownloadPlatform::from_filename(filename),
                None,
                "{filename} must not be an asset"
            );
        }
    }

    #[test]
    fn platform_slots_keep_their_short_routes_and_media_types() {
        assert_eq!(
            ClientDownloadPlatform::from_slug("android"),
            Some(ClientDownloadPlatform::Android)
        );
        assert_eq!(ClientDownloadPlatform::from_slug("android "), None);
        assert_eq!(ClientDownloadPlatform::from_slug("macos"), None);
        assert_eq!(
            ClientDownloadPlatform::Android.content_type(),
            "application/vnd.android.package-archive"
        );
        assert_eq!(
            ClientDownloadPlatform::WindowsX64.content_type(),
            "application/octet-stream"
        );
        let mut config = ClientDownloadsConfig {
            source: ClientDownloadSource::Hosted,
            ..ClientDownloadsConfig::default()
        };
        config.set_platform(ClientDownloadPlatform::Android, "https://d/a".to_owned());
        assert_eq!(
            config.available_platforms(),
            vec![ClientDownloadPlatform::Android]
        );
        assert!(config.has_native_download());
        assert_eq!(
            config.platform(ClientDownloadPlatform::MacosArm64),
            None,
            "a slot without an asset offers no link"
        );
    }

    #[test]
    fn calver_orders_betas_before_their_stable_and_reads_decimal_components() {
        let ordered = [
            "2026.12.1-beta.2",
            "2026.12.1-beta.10",
            "2026.12.1",
            "2026.12.2",
            "2026.12.10",
        ];
        let mut sorted = ordered.to_vec();
        sorted.sort_by_key(|version| CalVer::from_str(version).expect("a version").order_key());
        assert_eq!(sorted, ordered);
        assert_eq!(
            CalVer::newest(["2026.12.2", "not-a-version", "2026.12.10"]),
            Some(CalVer::from_str("2026.12.10").expect("a version"))
        );
        assert_eq!(CalVer::newest(Vec::new()), None);
        assert!(
            CalVer::from_str("2026.12.0-beta.2")
                .expect("a beta")
                .is_beta()
        );
        assert_eq!(
            CalVer::from_str("2026.12.0-beta.2")
                .expect("a beta")
                .to_string(),
            "2026.12.0-beta.2"
        );
    }

    #[test]
    fn calver_ord_agrees_with_its_order_key() {
        let beta = CalVer::from_str("2026.12.1-beta.1").expect("a beta");
        let stable = CalVer::from_str("2026.12.1").expect("the stable");
        assert!(
            beta < stable,
            "every Beta sorts before the Stable of its version, the reverse of the field order"
        );
        assert_eq!(stable.cmp(&beta), Ordering::Greater);
        assert_eq!(beta.cmp(&beta), Ordering::Equal);
        assert_eq!(beta.partial_cmp(&beta), Some(Ordering::Equal));

        // Sorting by the trait and by the key yields one order, which a
        // `BTreeMap` and `newest` agree with.
        let spelled = [
            "2026.12.10",
            "2026.12.2-beta.3",
            "2026.12.2",
            "2026.12.2-beta.1",
            "2026.12.1",
            "2027.1.0-beta.1",
            "2027.1.0",
        ];
        let mut by_trait: Vec<CalVer> = spelled
            .iter()
            .map(|version| CalVer::from_str(version).expect("a version"))
            .collect();
        by_trait.sort();
        let mut by_key = by_trait.clone();
        by_key.sort_by_key(|version| version.order_key());
        assert_eq!(by_trait, by_key);
        let ordered: Vec<String> = by_trait.iter().map(ToString::to_string).collect();
        assert_eq!(
            ordered,
            [
                "2026.12.1",
                "2026.12.2-beta.1",
                "2026.12.2-beta.3",
                "2026.12.2",
                "2026.12.10",
                "2027.1.0-beta.1",
                "2027.1.0",
            ]
        );
        for pair in by_trait.windows(2) {
            assert!(pair[0] < pair[1]);
            assert_eq!(
                pair[0].order_key().cmp(&pair[1].order_key()),
                Ordering::Less
            );
        }
        assert_eq!(by_trait.last().copied(), CalVer::newest(spelled));
        let tree: std::collections::BTreeMap<CalVer, ()> =
            by_trait.iter().map(|version| (*version, ())).collect();
        assert_eq!(tree.into_keys().collect::<Vec<_>>(), by_trait);
    }

    #[test]
    fn calver_refuses_anything_the_release_script_refuses() {
        for version in [
            "",
            "2026.12",
            "2026.12.1.1",
            "2026.13.1",
            "2025.12.1",
            "2026.12.01",
            "2026.00.1",
            "2026.12.1000",
            "2026.12.1-beta.0",
            "2026.12.1-beta.99",
            "2026.12.1-rc.1",
            "2026.12.1-beta",
            "v2026.12.1",
            "2026.12.1 ",
        ] {
            assert!(
                CalVer::from_str(version).is_err(),
                "{version:?} must not be a release version"
            );
        }
    }

    fn env(mode: Option<&str>, dir: Option<&str>, base_url: Option<&str>) -> ClientDownloadsEnv {
        ClientDownloadsEnv {
            mode: mode.map(str::to_owned),
            dir: dir.map(str::to_owned),
            base_url: base_url.map(str::to_owned),
            version: None,
            platforms: None,
        }
    }

    fn facts(cluster: bool, official: Option<&'static str>) -> ClientDownloadsFacts {
        ClientDownloadsFacts {
            cluster,
            official_version: official,
        }
    }

    #[test]
    fn an_unconfigured_release_build_links_its_own_release() {
        assert_eq!(
            resolve_plan(
                &ClientDownloadsEnv::default(),
                facts(false, Some("2026.12.1"))
            )
            .expect("the official source"),
            ClientDownloadsPlan::Official {
                version: Some("2026.12.1".to_owned())
            }
        );
        assert_eq!(
            resolve_plan(&ClientDownloadsEnv::default(), facts(false, None))
                .expect("the official releases page"),
            ClientDownloadsPlan::Official { version: None },
            "a development build offers the releases page, never a version link"
        );
    }

    #[test]
    fn the_off_mode_hides_every_native_download() {
        assert_eq!(
            resolve_plan(
                &env(Some("off"), None, None),
                facts(false, Some("2026.12.1"))
            )
            .expect("the off mode"),
            ClientDownloadsPlan::Off
        );
        assert_eq!(
            resolve_plan(&env(Some("OFF"), None, None), facts(false, None))
                .expect("the off mode ignores case"),
            ClientDownloadsPlan::Off
        );
        assert!(resolve_plan(&env(Some("off"), Some("/tmp"), None), facts(false, None)).is_err());
        assert!(
            resolve_plan(&env(Some("on"), None, None), facts(false, None)).is_err(),
            "only off is a mode"
        );
    }

    #[test]
    fn a_directory_and_a_base_url_are_never_combined() {
        let dir = std::env::temp_dir();
        let dir = dir.to_string_lossy().into_owned();
        assert!(
            resolve_plan(
                &env(None, Some(&dir), Some("https://dl.example.com/neha")),
                facts(false, None)
            )
            .is_err()
        );
        assert_eq!(
            resolve_plan(&env(None, Some(&dir), None), facts(false, None))
                .expect("a readable directory"),
            ClientDownloadsPlan::Hosted {
                dir: PathBuf::from(&dir)
            }
        );
        assert!(
            resolve_plan(
                &env(None, Some("/nonexistent/neha-downloads"), None),
                facts(false, None)
            )
            .is_err(),
            "a directory that does not exist refuses startup"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_directory_refuses_startup() {
        use std::os::unix::fs::PermissionsExt as _;

        let directory = tempfile::tempdir().expect("a temporary directory");
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o300))
            .expect("lock the directory");
        // The premise of this test: this process really cannot list the
        // directory. A privileged runner can, and then there is nothing to
        // assert here, so the case is skipped rather than passing vacuously.
        let readable_while_locked = std::fs::read_dir(directory.path()).is_ok();
        let locked = directory.path().display().to_string();
        let result = resolve_plan(&env(None, Some(&locked), None), facts(false, None));
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("restore the directory");
        if readable_while_locked {
            eprintln!("skipped: this runner lists a 0o300 directory as root");
            return;
        }
        let error = result.expect_err("an unlistable directory must refuse startup");
        let message = error.to_string();
        assert!(
            message.contains("NEHA_CLIENT_DOWNLOADS_DIR") && message.contains("cannot be read"),
            "the refusal must name the directory and why: {message}"
        );
    }

    #[test]
    fn a_cluster_deployment_refuses_a_local_directory() {
        let dir = std::env::temp_dir().to_string_lossy().into_owned();
        let error = resolve_plan(&env(None, Some(&dir), None), facts(true, None))
            .expect_err("a Cluster deployment owns no local volumes");
        assert!(
            error.to_string().contains("NEHA_CLIENT_DOWNLOADS_BASE_URL"),
            "{error}"
        );
    }

    #[test]
    fn a_mirror_needs_an_explicit_version_when_the_build_has_none() {
        let mut mirror = env(None, None, Some("https://dl.example.com/neha/v2026.12.1"));
        assert_eq!(
            resolve_plan(&mirror, facts(false, Some("2026.12.1"))).expect("a mirror"),
            ClientDownloadsPlan::Mirror {
                base_url: "https://dl.example.com/neha/v2026.12.1".to_owned(),
                version: "2026.12.1".to_owned(),
                platforms: ClientDownloadPlatform::ALL.to_vec(),
            }
        );
        assert!(
            resolve_plan(&mirror, facts(false, None)).is_err(),
            "a development build must name the mirrored version"
        );
        mirror.version = Some("2026.12.2".to_owned());
        mirror.platforms = Some("android, windows-x64".to_owned());
        assert_eq!(
            resolve_plan(&mirror, facts(false, None)).expect("a mirror with an override"),
            ClientDownloadsPlan::Mirror {
                base_url: "https://dl.example.com/neha/v2026.12.1".to_owned(),
                version: "2026.12.2".to_owned(),
                platforms: vec![
                    ClientDownloadPlatform::WindowsX64,
                    ClientDownloadPlatform::Android
                ],
            }
        );
        mirror.version = Some("v2026.12.2".to_owned());
        assert!(resolve_plan(&mirror, facts(false, None)).is_err());
    }

    #[test]
    fn an_override_version_or_platform_list_without_a_mirror_refuses_startup() {
        let platforms_only = ClientDownloadsEnv {
            platforms: Some("android".to_owned()),
            ..ClientDownloadsEnv::default()
        };
        assert!(resolve_plan(&platforms_only, facts(false, None)).is_err());
        let version_only = ClientDownloadsEnv {
            version: Some("2026.12.1".to_owned()),
            ..ClientDownloadsEnv::default()
        };
        assert!(resolve_plan(&version_only, facts(false, None)).is_err());
    }

    #[test]
    fn an_override_version_or_platform_list_is_refused_beside_the_off_mode_and_a_directory() {
        let dir = std::env::temp_dir().to_string_lossy().into_owned();
        for (mode, directory, setting) in [
            (Some("off"), None, "NEHA_CLIENT_DOWNLOADS_MODE=off"),
            (None, Some(dir.as_str()), "NEHA_CLIENT_DOWNLOADS_DIR"),
        ] {
            let overrides = [
                ClientDownloadsEnv {
                    version: Some("2026.12.1".to_owned()),
                    ..env(mode, directory, None)
                },
                ClientDownloadsEnv {
                    platforms: Some("android".to_owned()),
                    ..env(mode, directory, None)
                },
            ];
            for env in overrides {
                let error = resolve_plan(&env, facts(false, Some("2026.12.1")))
                    .expect_err("a value nothing would read must refuse startup");
                assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
                let message = error.to_string();
                assert!(
                    message.contains(setting) && message.contains("NEHA_CLIENT_DOWNLOADS_BASE_URL"),
                    "the refusal must name the source and the one the variables \
                     belong to: {message}"
                );
            }
        }
        // The same directory without an override is the hosted source.
        assert_eq!(
            resolve_plan(&env(None, Some(&dir), None), facts(false, None))
                .expect("a readable directory"),
            ClientDownloadsPlan::Hosted {
                dir: PathBuf::from(&dir)
            }
        );
    }

    #[test]
    fn the_platform_list_keeps_the_canonical_order_and_refuses_junk() {
        assert_eq!(
            parse_platforms("android,macos-arm64").expect("a platform list"),
            vec![
                ClientDownloadPlatform::MacosArm64,
                ClientDownloadPlatform::Android
            ]
        );
        for list in ["", " , ", "android,android", "smartphone"] {
            assert!(parse_platforms(list).is_err(), "{list:?} must be refused");
        }
        assert_eq!(
            parse_platforms("android,").expect("a trailing comma"),
            vec![ClientDownloadPlatform::Android],
            "a trailing comma is a harmless hand-edited list"
        );
    }

    #[test]
    fn a_mirror_base_url_is_one_clean_origin_with_a_path() {
        assert_eq!(
            validate_mirror_base_url(" https://dl.example.com/neha/v2026.12.1/ ")
                .expect("a mirror base URL"),
            "https://dl.example.com/neha/v2026.12.1"
        );
        assert_eq!(
            validate_mirror_base_url("http://127.0.0.1:8080/downloads").expect("a loopback mirror"),
            "http://127.0.0.1:8080/downloads"
        );
        assert_eq!(
            validate_mirror_base_url("http://localhost:8080").expect("a loopback mirror"),
            "http://localhost:8080"
        );
        for raw in [
            "",
            "http://dl.example.com/neha",
            "ftp://dl.example.com/neha",
            "file:///data/downloads",
            "https://user:secret@dl.example.com/neha",
            "https://dl.example.com/neha?ref=1",
            "https://dl.example.com/neha#top",
            "https://dl.example.com/\nneha",
            "https://",
            "/data/downloads",
        ] {
            assert!(
                validate_mirror_base_url(raw).is_err(),
                "{raw:?} must be refused"
            );
        }
    }

    #[test]
    fn the_official_links_name_one_immutable_versioned_asset() {
        assert_eq!(
            ClientDownloadsConfig::official_link("2026.12.1", ClientDownloadPlatform::MacosX64),
            "https://github.com/suraciii/neha/releases/download/v2026.12.1/\
             Neha-2026.12.1-mac-x64.dmg"
        );
        assert_eq!(
            ClientDownloadsConfig::official_release_url("2026.12.0-beta.2"),
            "https://github.com/suraciii/neha/releases/tag/v2026.12.0-beta.2"
        );
        assert_eq!(
            super::RELEASES_PAGE_URL,
            "https://github.com/suraciii/neha/releases"
        );
    }

    #[test]
    fn a_future_source_decodes_as_unknown_instead_of_failing() {
        let config: ClientDownloadsConfig = serde_json::from_value(serde_json::json!({
            "source": "cdn_farm",
            "version": "2026.12.1",
        }))
        .expect("an older reader decodes a future source");
        assert_eq!(config.source, ClientDownloadSource::Unknown);
        assert_eq!(config.version.as_deref(), Some("2026.12.1"));
        assert_eq!(ClientDownloadSource::Hosted.as_str(), "hosted");
        assert_eq!(
            serde_json::to_value(ClientDownloadSource::Mirror).expect("a source"),
            serde_json::json!("mirror")
        );
    }

    #[test]
    fn an_empty_config_omits_every_link_and_reports_no_native_download() {
        let config = ClientDownloadsConfig {
            source: ClientDownloadSource::Official,
            releases_url: Some(super::RELEASES_PAGE_URL.to_owned()),
            ..ClientDownloadsConfig::default()
        };
        assert!(!config.has_native_download());
        assert_eq!(
            serde_json::to_value(&config).expect("a config"),
            serde_json::json!({
                "source": "official",
                "releases_url": super::RELEASES_PAGE_URL,
            })
        );
    }
}
