//! `neha downloads sync`: keep a hosted installer directory current.
//!
//! A Hosted Deployment can serve the desktop and Android installers from one
//! directory (`NEHA_CLIENT_DOWNLOADS_DIR`). This command fills that directory
//! from a release upstream so the Operator never handles each file by hand:
//! it resolves the version, downloads every requested platform's immutable
//! version-stamped installer into a temporary file beside its final name,
//! verifies the bytes against the release's signed `manifest.json` (checked
//! with `manifest.json.sig` against the built-in official release key), and
//! only then renames the file into place. A failed verification or download
//! leaves the earlier installer untouched, and a successful sync removes the
//! same platform's earlier versions unless `--keep-old` is given.
//!
//! Every upstream request follows redirects itself and validates each hop
//! against the deployment's outbound policy before it is requested, the same
//! guard the Computer update source uses. No request carries a credential, so
//! a redirect to another origin has nothing to leak.

use std::fs::{self, OpenOptions};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::str::FromStr as _;
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use clap::{Subcommand, ValueEnum};
use neha::build_info;
use neha::client_downloads::{CalVer, ClientDownloadPlatform, RELEASES_PAGE_URL, parse_platforms};
use neha::config::{DeploymentPolicy, SecurityPolicy};
use neha::deployment::DeploymentMode;
use neha_crypto::release_manifest::{
    ReleaseManifest, VerifyingKey, official_verifying_key, parse_manifest, verify_manifest,
};
use neha_net::net::{apply_outbound_policy, endpoint_is_allowed, url_is_loopback};
use neha_space::config::{
    outbound_allowlist_from_env, outbound_proxy_from_env, private_endpoints_override_from_env,
};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncWrite, AsyncWriteExt as _};
use url::Url;

use super::escape_text;

/// The official releases page: its `.atom` feed lists every channel, and its
/// `download/v<version>/` paths hold each release's assets.
const DEFAULT_UPSTREAM: &str = RELEASES_PAGE_URL;
/// Redirect hops one upstream request follows before it is refused.
const MAX_REDIRECTS: usize = 5;
/// The hard total time for control requests: the feed and the small manifests.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(12);
/// The separate total budget for one installer body, which must not inherit
/// the control-request deadline.
const INSTALLER_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The longest wait for one stalled read before the request fails.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The suffix of the temporary file an installer downloads into.
const PARTIAL_SUFFIX: &str = ".partial";
/// The opening of a feed entry's link element.
const LINK_OPEN: &str = "<link";
/// The largest `manifest.json.sig` document read into memory.
const MAX_SIGNATURE_BYTES: u64 = 64 * 1024;

#[derive(Subcommand)]
pub(super) enum DownloadsCommand {
    /// Download or refresh the client installers a Deployment serves.
    Sync {
        /// The existing directory the Deployment serves installers from.
        #[arg(long)]
        dir: PathBuf,
        /// One exact release version, such as 2026.12.1 or 2026.12.1-beta.2.
        #[arg(long, conflicts_with = "channel")]
        version: Option<String>,
        /// Resolve the newest release of one channel from the releases feed.
        #[arg(long, conflicts_with = "version")]
        channel: Option<Channel>,
        /// The platform slots to sync, comma-separated; defaults to all four.
        #[arg(long, value_name = "SLOT[,SLOT...]")]
        platforms: Option<String>,
        /// The release base URL to sync from.
        #[arg(long, default_value = build_info::release_base_url())]
        upstream: String,
        /// Keep the installers of earlier versions instead of removing them.
        #[arg(long)]
        keep_old: bool,
        /// Declare that this Deployment serves many Spaces, exactly as
        /// `neha serve --multi-space` does. A multi-Space Deployment refuses
        /// private endpoints by default, so the sync must know it is one;
        /// leaving this off on such a Deployment widens the sync past it.
        #[arg(long)]
        multi_space: bool,
    },
}

/// The release channels the releases feed distinguishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(super) enum Channel {
    /// The newest release that is not a Beta.
    Stable,
    /// The newest release, Beta or not.
    Beta,
}

impl Channel {
    fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    /// The newest release in `versions` this channel publishes.
    ///
    /// The feed does not mark prereleases; a prerelease of this project is
    /// exactly a Beta version, so Stable means a version without a Beta suffix.
    fn newest(self, versions: &[CalVer]) -> Option<CalVer> {
        versions
            .iter()
            .copied()
            .filter(|version| match self {
                Self::Stable => !version.is_beta(),
                Self::Beta => true,
            })
            .max_by_key(|version| version.order_key())
    }
}

/// How a sync decides which version to fetch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VersionRequest {
    /// One version named on the command line, or this build's own version.
    Exact(CalVer),
    /// The newest release of a channel, read from the releases feed.
    Channel(Channel),
}

impl VersionRequest {
    /// Reads the version options: `--version` wins, then `--channel`, then
    /// this build's own version, which only a release build carries.
    fn resolve(version: Option<&str>, channel: Option<Channel>) -> Result<Self> {
        Self::resolve_for_build(
            version,
            channel,
            build_info::is_release_build(),
            build_info::APP_VERSION,
        )
    }

    /// [`Self::resolve`] around one build's facts, so a test can name either
    /// kind of build.
    ///
    /// A development build's version is whatever the workspace manifest says,
    /// which names no published release, so it is refused in favour of the two
    /// flags that do name one.
    fn resolve_for_build(
        version: Option<&str>,
        channel: Option<Channel>,
        release_build: bool,
        app_version: &str,
    ) -> Result<Self> {
        match (version, channel) {
            (Some(raw), _) => {
                let version = CalVer::from_str(raw).map_err(|error| {
                    anyhow::anyhow!("--version was refused: {}", version_refusal(error))
                })?;
                Ok(Self::Exact(version))
            }
            (None, Some(channel)) => Ok(Self::Channel(channel)),
            (None, None) if !release_build => Err(anyhow::anyhow!(
                "this is a development build ({app_version}), which names no published \
                 release; pass --version or --channel"
            )),
            (None, None) => Ok(Self::Exact(
                CalVer::from_str(app_version).map_err(|_| {
                    anyhow::anyhow!(
                        "this build has no release version ({app_version}); pass --version or --channel"
                    )
                })?,
            )),
        }
    }
}

/// The shared version parser's reason, without its configuration framing.
fn version_refusal(error: neha::config::ConfigError) -> String {
    match error {
        neha::config::ConfigError::Invalid(reason) => reason,
        other => other.to_string(),
    }
}

/// Everything one sync needs, validated before any request is made.
#[derive(Debug)]
struct SyncOptions {
    /// The directory the Deployment serves.
    dir: PathBuf,
    /// How the version was chosen.
    version: VersionRequest,
    /// The platform slots to sync, in canonical order.
    platforms: Vec<ClientDownloadPlatform>,
    /// The validated release base URL, without a trailing slash.
    upstream: String,
    /// Whether earlier versions stay.
    keep_old: bool,
}

impl SyncOptions {
    /// Validates every option.
    ///
    /// The directory must already exist: the Operator creates the volume the
    /// Deployment mounts, and a mistyped path must not silently fill a
    /// directory nothing serves. A symbolic link is refused so the command
    /// always names the directory it writes into.
    fn new(
        dir: PathBuf,
        version: Option<&str>,
        channel: Option<Channel>,
        platforms: Option<&str>,
        upstream: &str,
        keep_old: bool,
    ) -> Result<Self> {
        let metadata = fs::symlink_metadata(&dir)
            .with_context(|| format!("cannot inspect {}", shown(&dir)))?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "{} is a symbolic link; pass the directory itself",
            shown(&dir)
        );
        ensure!(metadata.is_dir(), "{} is not a directory", shown(&dir));
        Ok(Self {
            dir,
            version: VersionRequest::resolve(version, channel)?,
            platforms: match platforms {
                Some(list) => platform_list(list)?,
                None => ClientDownloadPlatform::ALL.to_vec(),
            },
            upstream: validate_upstream(upstream)?,
            keep_old,
        })
    }
}

/// Reads `--platforms` through the shared platform-list parser, which keeps
/// the canonical order and refuses an unknown, repeated, or empty list.
fn platform_list(list: &str) -> Result<Vec<ClientDownloadPlatform>> {
    parse_platforms(list).map_err(|_| {
        anyhow::anyhow!(
            "--platforms {list:?} is invalid; use a comma-separated list of \
             macos-arm64, windows-x64, android"
        )
    })
}

/// Validates `--upstream` and returns it without a trailing slash.
///
/// Only `https://` without userinfo, query, or fragment is accepted: every
/// asset and feed URL is built under it, and plain HTTP would let a network
/// observer swap the manifest an installer is verified against.
fn validate_upstream(raw: &str) -> Result<String> {
    let value = raw.trim();
    let refused = |reason: &str| {
        anyhow::anyhow!(
            "--upstream {reason}; use one https:// release page such as {DEFAULT_UPSTREAM}"
        )
    };
    ensure!(!value.is_empty(), "{}", refused("must not be empty"));
    ensure!(
        !value.chars().any(char::is_control),
        "{}",
        refused("must not contain control characters")
    );
    let parsed = Url::parse(value).map_err(|_| refused("must be one absolute URL"))?;
    ensure!(
        parsed.scheme() == "https",
        "{}",
        refused("must be an https URL")
    );
    ensure!(
        parsed.host_str().is_some_and(|host| !host.is_empty()),
        "{}",
        refused("must name a host")
    );
    ensure!(
        parsed.path() != "/",
        "{}",
        refused("must name a path below the host")
    );
    ensure!(
        parsed.username().is_empty() && parsed.password().is_none(),
        "{}",
        refused("must not contain userinfo")
    );
    ensure!(
        parsed.query().is_none(),
        "{}",
        refused("must not contain a query")
    );
    ensure!(
        parsed.fragment().is_none(),
        "{}",
        refused("must not contain a fragment")
    );
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

/// Runs `neha downloads sync`.
pub(super) async fn run(command: DownloadsCommand) -> Result<()> {
    let DownloadsCommand::Sync {
        dir,
        version,
        channel,
        platforms,
        upstream,
        keep_old,
        multi_space,
    } = command;
    let options = SyncOptions::new(
        dir,
        version.as_deref(),
        channel,
        platforms.as_deref(),
        &upstream,
        keep_old,
    )?;
    let verifying_key = official_verifying_key()
        .map_err(|error| anyhow::anyhow!("official release public key is unavailable: {error}"))?;
    let report = sync(
        &options,
        &HttpFetcher::new(outbound_policy(multi_space)?)?,
        Limits::default(),
        &verifying_key,
    )
    .await?;
    finish(&report, options.platforms.len())
}

/// Prints one sync's report and fails it when anything was skipped.
///
/// Every skipped platform and every failed cleanup already has its line, so
/// the error only counts them and points at those lines; a sync whose every
/// platform landed but whose cleanup failed names the cleanup alone.
fn finish(report: &Report, platforms: usize) -> Result<()> {
    for line in &report.lines {
        println!("{line}");
    }
    let mut problems = Vec::new();
    if !report.failed_slots.is_empty() {
        problems.push(format!(
            "{} of {platforms} platforms could not be synced",
            report.failed_slots.len()
        ));
    }
    if !report.cleanup_errors.is_empty() {
        problems.push(format!(
            "{} earlier installer(s) could not be removed",
            report.cleanup_errors.len()
        ));
    }
    ensure!(
        problems.is_empty(),
        "{}; the lines above name each file, and nothing was replaced without verification",
        problems.join(" and ")
    );
    Ok(())
}

/// The outbound policy the Operator's environment already configures for the
/// Deployment, so the sync reaches what the Deployment reaches and no more.
///
/// The assembly goes through the same builders a running Deployment uses
/// rather than setting the fields directly: a non-empty
/// `NEHA_OUTBOUND_ALLOWLIST` switches private endpoints off unless
/// `NEHA_ALLOW_PRIVATE_ENDPOINTS` says otherwise, and reading only the override
/// would silently widen the sync past what the Deployment itself permits.
fn outbound_policy(multi_space_flag: bool) -> Result<SecurityPolicy> {
    outbound_policy_from(OutboundEnv {
        deployment: DeploymentMode::from_env_lookup(|name| std::env::var_os(name))?,
        // The same composition `neha serve` uses: the flag, or the environment
        // beside it. A Deployment started with `--multi-space` and no variable
        // is still a multi-Space Deployment, and the sync must count it as one.
        multi_space: multi_space_flag
            || std::env::var("NEHA_MULTI_SPACE").is_ok_and(|value| value == "1"),
        allowlist: outbound_allowlist_from_env()?,
        private_endpoints: private_endpoints_override_from_env()?,
        proxy: outbound_proxy_from_env()?,
    })
}

/// The environment facts one sync's egress policy is resolved from.
struct OutboundEnv {
    /// The Deployment topology, whose own baseline differs by mode.
    deployment: DeploymentMode,
    /// Whether this host serves many Spaces, which fails closed by default.
    multi_space: bool,
    /// `NEHA_OUTBOUND_ALLOWLIST`, already parsed.
    allowlist: Vec<neha::config::OutboundAllowEntry>,
    /// `NEHA_ALLOW_PRIVATE_ENDPOINTS`, when the Operator set it.
    private_endpoints: Option<bool>,
    /// `NEHA_OUTBOUND_PROXY`, when the Operator set it.
    proxy: Option<String>,
}

/// The policy one already-read environment produces.
///
/// The baseline comes from the Deployment's own resolver, not from
/// `DeploymentPolicy::default()`: a multi-Space Deployment refuses private
/// endpoints unless an allowlist or the override says otherwise, and the sync
/// must start from that same baseline rather than from the single-Space one. A
/// SingleOrigin Cluster Deployment keeps the single-Space baseline, as
/// `DeploymentPolicy::resolve` decides it. The builders then apply the
/// Operator's allowlist and override in the order `neha serve` applies them, so
/// this can never be wider than the Deployment beside it.
fn outbound_policy_from(env: OutboundEnv) -> Result<SecurityPolicy> {
    let policy = DeploymentPolicy::resolve(
        env.deployment,
        env.multi_space,
        // A multi-Space policy needs a domain to name its subdomain layout;
        // the sync never uses the address mode, so any valid spelling serves.
        env.multi_space.then_some("localhost"),
        false,
        false,
        None,
    )
    .map_err(|error| anyhow::anyhow!("the Deployment policy could not be resolved: {error}"))?;
    let policy = policy
        .with_outbound_allowlist(env.allowlist)
        .with_private_endpoints(env.private_endpoints)
        .with_outbound_proxy(env.proxy);
    Ok(policy.security)
}

/// The byte limits one sync enforces.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// The largest installer the sync writes.
    max_installer_bytes: u64,
    /// The largest feed or manifest document held in memory.
    max_document_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_installer_bytes: 512 * 1024 * 1024,
            max_document_bytes: 1024 * 1024,
        }
    }
}

/// A SHA-256 digest and the size of the bytes it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Digest {
    sha256: String,
    size: u64,
}

impl Digest {
    /// The manifest entry naming one exact asset filename.
    ///
    /// Artifacts are keyed by `"{target}/{kind}"`, whose `kind` spelling has
    /// changed between releases; the filename is the stable contract.
    fn in_manifest(manifest: &ReleaseManifest, filename: &str) -> Option<Self> {
        manifest
            .artifacts
            .values()
            .find(|artifact| artifact.filename == filename)
            .map(|artifact| Self {
                sha256: artifact.sha256.clone(),
                size: artifact.size,
            })
    }
}

/// What one sync did, as the command prints it.
#[derive(Debug, Default)]
struct Report {
    lines: Vec<String>,
    /// The platform slots that could not be synced.
    failed_slots: Vec<ClientDownloadPlatform>,
    /// The earlier installers that could not be removed.
    cleanup_errors: Vec<String>,
}

/// Syncs every requested platform into the directory.
async fn sync(
    options: &SyncOptions,
    fetcher: &impl Fetcher,
    limits: Limits,
    verifying_key: &VerifyingKey,
) -> Result<Report> {
    let mut report = Report::default();
    let version = resolve_version(options.version, &options.upstream, fetcher, limits).await?;
    let version_text = version.to_string();
    report
        .lines
        .push(format!("Version {version_text} from {}", options.upstream));
    let base = format!("{}/download/v{version_text}", options.upstream);
    let manifest = load_manifest(fetcher, &base, &version_text, limits, verifying_key).await?;

    let mut synced: Vec<(ClientDownloadPlatform, CalVer)> = Vec::new();
    for slot in &options.platforms {
        let filename = slot.filename(&version_text);
        let expected = Digest::in_manifest(&manifest, &filename)
            .ok_or_else(|| anyhow::anyhow!("manifest.json names no digest for this file"));
        let outcome = match expected {
            Ok(expected) => {
                sync_slot(
                    &options.dir,
                    &filename,
                    &url(&format!("{base}/{filename}"))?,
                    &expected,
                    fetcher,
                    limits,
                )
                .await
            }
            Err(reason) => Err(reason),
        };
        let label = format!("{:<12} {filename}", slot.slug());
        match outcome {
            Ok(SlotOutcome::Downloaded(size)) => {
                report
                    .lines
                    .push(format!("{label}  downloaded {size} bytes, sha256 verified"));
                synced.push((*slot, version));
            }
            Ok(SlotOutcome::AlreadyCurrent) => {
                report
                    .lines
                    .push(format!("{label}  already current, sha256 verified"));
                synced.push((*slot, version));
            }
            Err(error) => {
                report.lines.push(format!("{label}  skipped: {error:#}"));
                report.failed_slots.push(*slot);
            }
        }
    }

    if options.keep_old {
        report
            .lines
            .push("Earlier versions kept (--keep-old).".to_owned());
    } else if !synced.is_empty() {
        let (removed, errors) = remove_older_versions(&options.dir, &synced);
        for (name, slot) in removed {
            report
                .lines
                .push(format!("Removed {name} (an earlier {}).", slot.slug()));
        }
        // Each failure is its own line, so the command's closing summary can
        // point at the lines above for the file it names.
        for error in &errors {
            report
                .lines
                .push(format!("Earlier installer left in place: {error}"));
        }
        report.cleanup_errors.extend(errors);
    }
    Ok(report)
}

/// The version a sync fetches.
async fn resolve_version(
    request: VersionRequest,
    upstream: &str,
    fetcher: &impl Fetcher,
    limits: Limits,
) -> Result<CalVer> {
    match request {
        VersionRequest::Exact(version) => Ok(version),
        VersionRequest::Channel(channel) => {
            // GitHub publishes every release, prereleases included, in this
            // feed; `releases/latest` would skip a Beta channel's newest.
            let feed_url = url(&format!("{upstream}.atom"))?;
            if let Some(feed) = fetcher
                .document(&feed_url, limits.max_document_bytes)
                .await
                .context("cannot read the releases feed")?
            {
                let feed =
                    String::from_utf8(feed).context("the releases feed is not UTF-8 text")?;
                return channel
                    .newest(&feed_versions(&feed, upstream))
                    .ok_or_else(|| {
                        anyhow::anyhow!("the releases feed names no {} release", channel.name())
                    });
            }
            // CDN mirrors publish static JSON channel pointers under
            // `<upstream>/latest/<channel>.json` instead of a GitHub Atom feed.
            let pointer_url = url(&format!("{upstream}/latest/{}.json", channel.name()))?;
            let Some(pointer) = fetcher
                .document(&pointer_url, limits.max_document_bytes)
                .await
                .context("cannot read the channel pointer")?
            else {
                bail!("the releases feed {feed_url} does not exist");
            };
            let version = parse_channel_pointer(&pointer)?;
            channel.newest(&[version]).ok_or_else(|| {
                anyhow::anyhow!(
                    "the {} channel pointer names an incompatible version {version}",
                    channel.name()
                )
            })
        }
    }
}

/// Parses a CDN channel pointer document (`{"version": "<CalVer>", ...}`).
fn parse_channel_pointer(bytes: &[u8]) -> Result<CalVer> {
    #[derive(serde::Deserialize)]
    struct ChannelPointer {
        version: String,
    }
    let parsed: ChannelPointer =
        serde_json::from_slice(bytes).context("the channel pointer is not valid JSON")?;
    CalVer::from_str(parsed.version.trim())
        .map_err(|_| anyhow::anyhow!("the channel pointer names an invalid version"))
}

/// The release versions a releases feed names, in feed order.
///
/// GitHub writes each entry's release tag in its official alternate link, so
/// only that link is read: a title is editable and an entry's HTML content may
/// quote any third-party URL. The link must point under `upstream`, and only a
/// canonical CalVer tag counts; anything else is skipped.
fn feed_versions(feed: &str, upstream: &str) -> Vec<CalVer> {
    let prefix = format!("{upstream}/tag/v");
    feed.split("<entry>")
        .skip(1)
        .filter_map(|entry| feed_release_tag(&without_content(entry)?, &prefix))
        .collect()
}

/// The entry without its `<content>` elements, whose HTML may quote
/// third-party URLs; `None` when one is unterminated, so the entry is skipped.
///
/// A self-closing `<content .../>` holds no HTML and has no closing tag, so it
/// ends at its own `>`; searching on for `</content>` would drop the entry.
fn without_content(entry: &str) -> Option<String> {
    let mut kept = String::with_capacity(entry.len());
    let mut rest = entry;
    while let Some(start) = rest.find("<content") {
        kept.push_str(&rest[..start]);
        let after_tag = start + rest[start..].find('>')?;
        // A well-formed opening tag ends with its name or a closing quote, so
        // a `/` right before the `>` marks a self-closing element; a slash
        // inside an attribute value, such as `xml:base="https://host/"`, sits
        // before the quote and never ends the tag.
        if rest[..after_tag].ends_with('/') {
            rest = &rest[after_tag + 1..];
            continue;
        }
        let after_close = after_tag + rest[after_tag..].find("</content>")? + "</content>".len();
        rest = &rest[after_close..];
    }
    kept.push_str(rest);
    Some(kept)
}

/// The canonical release version one entry's link elements name, reading
/// every link until one points at a CalVer release under `prefix`.
fn feed_release_tag(entry: &str, prefix: &str) -> Option<CalVer> {
    let mut rest = entry;
    while let Some(start) = rest.find(LINK_OPEN) {
        let tag = &rest[start..];
        let end = tag.find('>')?;
        if let Some((_, href)) = tag[..end].split_once("href=\"")
            && let Some(tag) = href.strip_prefix(prefix)
            && let Some(end) = tag.find('"')
            && let Ok(version) = CalVer::from_str(&tag[..end])
        {
            return Some(version);
        }
        rest = &tag[LINK_OPEN.len()..];
    }
    None
}

/// Fetches and verifies the release's signed `manifest.json` against
/// `manifest.json.sig` and `verifying_key`.
async fn load_manifest(
    fetcher: &impl Fetcher,
    base: &str,
    version: &str,
    limits: Limits,
    verifying_key: &VerifyingKey,
) -> Result<ReleaseManifest> {
    let manifest_url = url(&format!("{base}/manifest.json"))?;
    let Some(bytes) = fetcher
        .document(&manifest_url, limits.max_document_bytes)
        .await
        .context("cannot read manifest.json")?
    else {
        bail!("the upstream has no manifest.json for this release");
    };
    let sig_url = url(&format!("{base}/manifest.json.sig"))?;
    let Some(sig_bytes) = fetcher
        .document(&sig_url, limits.max_document_bytes.min(MAX_SIGNATURE_BYTES))
        .await
        .context("cannot read manifest.json.sig")?
    else {
        bail!("the upstream has no manifest.json.sig for this release");
    };
    let signature = String::from_utf8(sig_bytes).context("manifest.json.sig is not UTF-8 text")?;
    let manifest = parse_manifest(&bytes)
        .map_err(|error| anyhow::anyhow!("manifest.json is malformed: {error}"))?;
    verify_manifest(&manifest, &signature, verifying_key)
        .map_err(|error| anyhow::anyhow!("manifest.json signature verification failed: {error}"))?;
    ensure!(
        manifest.version == version,
        "manifest.json names version {} rather than {version}",
        manifest.version
    );
    Ok(manifest)
}

/// One platform's result.
enum SlotOutcome {
    Downloaded(u64),
    AlreadyCurrent,
}

/// Downloads one installer into place unless the current file already matches.
async fn sync_slot(
    dir: &Path,
    filename: &str,
    url: &Url,
    expected: &Digest,
    fetcher: &impl Fetcher,
    limits: Limits,
) -> Result<SlotOutcome> {
    let final_path = dir.join(filename);
    if digest_of_regular_file(&final_path).as_ref() == Some(expected) {
        return Ok(SlotOutcome::AlreadyCurrent);
    }
    let (partial, file) = PartialFile::create(&dir.join(format!(".{filename}{PARTIAL_SUFFIX}")))?;
    // Never write past the smaller of the hard limit and the expected size,
    // so a padded or oversized body stops at the first extra byte.
    let mut writer = InstallerWriter::new(file, limits.max_installer_bytes.min(expected.size));
    fetcher
        .install(url, limits.max_installer_bytes, &mut writer)
        .await?;
    let digest = writer.finish().await?;
    ensure!(
        digest.size == expected.size,
        "the download is {} bytes but the release names {} bytes",
        digest.size,
        expected.size
    );
    ensure!(
        digest.sha256 == expected.sha256,
        "the download does not match the release SHA-256"
    );
    partial.publish(&final_path)?;
    Ok(SlotOutcome::Downloaded(digest.size))
}

/// The temporary file one installer downloads into, removed unless it is
/// published.
struct PartialFile {
    path: PathBuf,
    armed: bool,
}

impl PartialFile {
    /// Creates the empty file beside its final name, in the same directory so
    /// the publish is one rename.
    ///
    /// `create_new` refuses any existing path, a symbolic link included, so a
    /// leftover from an interrupted sync is reported instead of appended to.
    fn create(path: &Path) -> Result<(Self, tokio::fs::File)> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = match options.open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => bail!(
                "{} is left over from an interrupted sync or another sync is running; remove it and run again",
                shown(path)
            ),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot create {}", shown(path)));
            }
        };
        Ok((
            Self {
                path: path.to_owned(),
                armed: true,
            },
            tokio::fs::File::from_std(file),
        ))
    }

    /// Renames the finished file over its final name.
    fn publish(mut self, final_path: &Path) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // The Deployment may serve the directory as another user.
            fs::set_permissions(&self.path, fs::Permissions::from_mode(0o644))
                .with_context(|| format!("cannot set the mode of {}", shown(&self.path)))?;
        }
        fs::rename(&self.path, final_path).with_context(|| {
            format!(
                "cannot publish {} as {}",
                shown(&self.path),
                shown(final_path)
            )
        })?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The partial file as a sink: it counts and hashes what is written and
/// refuses one byte over its cap, so an oversized or padded body never
/// reaches the disk in full.
struct InstallerWriter {
    file: tokio::fs::File,
    hasher: Sha256,
    size: u64,
    cap: u64,
}

impl InstallerWriter {
    fn new(file: tokio::fs::File, cap: u64) -> Self {
        Self {
            file,
            hasher: Sha256::new(),
            size: 0,
            cap,
        }
    }

    /// Flushes the file to disk and returns the digest of what was written.
    async fn finish(self) -> Result<Digest> {
        self.file
            .sync_all()
            .await
            .context("cannot flush the downloaded installer")?;
        Ok(Digest {
            sha256: hex_digest(&self.hasher.finalize()),
            size: self.size,
        })
    }
}

impl AsyncWrite for InstallerWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        let room = this.cap.saturating_sub(this.size);
        if room == 0 {
            return Poll::Ready(Err(io::Error::other(
                "the download exceeds the release's size",
            )));
        }
        let allowed = buf.len().min(room as usize);
        match Pin::new(&mut this.file).poll_write(cx, &buf[..allowed]) {
            Poll::Ready(Ok(written)) => {
                this.hasher.update(&buf[..written]);
                this.size += written as u64;
                Poll::Ready(Ok(written))
            }
            other => other,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.file).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.file).poll_shutdown(cx)
    }
}

/// The digest of a regular file at `path`, or `None` when there is none or it
/// cannot be read. A symbolic link is not followed.
fn digest_of_regular_file(path: &Path) -> Option<Digest> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            return Some(Digest {
                sha256: hex_digest(&hasher.finalize()),
                size,
            });
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
}

/// Removes every regular file that names an earlier version of a synced
/// platform, returning what was removed and what could not be. A newer
/// version the Operator placed on purpose stays.
fn remove_older_versions(
    dir: &Path,
    synced: &[(ClientDownloadPlatform, CalVer)],
) -> (Vec<(String, ClientDownloadPlatform)>, Vec<String>) {
    let mut removed = Vec::new();
    let mut errors = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            return (
                removed,
                vec![format!("cannot read {}: {error}", shown(dir))],
            );
        }
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some((slot, version)) = ClientDownloadPlatform::from_filename(&name) else {
            continue;
        };
        let Some((_, current)) = synced.iter().find(|(done, _)| *done == slot) else {
            continue;
        };
        let Ok(version) = CalVer::from_str(&version) else {
            continue;
        };
        if version.order_key() < current.order_key()
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            match fs::remove_file(entry.path()) {
                Ok(()) => removed.push((name, slot)),
                Err(error) => errors.push(format!("cannot remove {}: {error}", name)),
            }
        }
    }
    (removed, errors)
}

/// What a sync needs from the network.
///
/// The HTTP implementation follows redirects itself and validates every hop
/// against the outbound policy before it is requested; tests inject a local
/// implementation so no test reaches the network.
trait Fetcher {
    /// Returns one small document, or `None` when the upstream has no such
    /// file.
    async fn document(&self, url: &Url, max: u64) -> Result<Option<Vec<u8>>>;

    /// Streams one body into `sink`, refusing a body the upstream declares
    /// longer than `max`.
    async fn install(
        &self,
        url: &Url,
        max: u64,
        sink: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<()>;
}

/// The credential-free upstream client every request goes through.
struct HttpFetcher {
    http: reqwest::Client,
    security: SecurityPolicy,
    /// The loopback-HTTP fixture the redirect tests use; production never
    /// allows plain HTTP.
    allow_loopback_http: bool,
}

impl HttpFetcher {
    /// Builds the production client under the deployment's outbound policy.
    fn new(security: SecurityPolicy) -> Result<Self> {
        Self::build(security, false)
    }

    fn build(security: SecurityPolicy, allow_loopback_http: bool) -> Result<Self> {
        let builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONTROL_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .user_agent(concat!("neha/", env!("CARGO_PKG_VERSION")));
        let builder = if allow_loopback_http {
            // Ambient proxies must not stand between the fixture and the client.
            builder.no_proxy()
        } else {
            builder
        };
        let builder = apply_outbound_policy(builder, &security, false)
            .context("NEHA_OUTBOUND_PROXY is not a valid proxy URL")?;
        let http = builder
            .build()
            .context("the upstream HTTP client could not be built")?;
        Ok(Self {
            http,
            security,
            allow_loopback_http,
        })
    }

    /// Decides whether one upstream URL, original or a redirect target, may be
    /// requested.
    fn validate_url(&self, url: &Url) -> Result<()> {
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "the upstream must not carry credentials"
        );
        let loopback_http =
            self.allow_loopback_http && url.scheme() == "http" && url_is_loopback(url);
        ensure!(
            loopback_http || url.scheme() == "https",
            "the upstream must be an https URL"
        );
        let Some(host) = url.host_str() else {
            bail!("the upstream must name a host");
        };
        ensure!(
            !host.is_empty() && endpoint_is_allowed(&self.security, host, loopback_http),
            "the upstream host is refused by the outbound policy"
        );
        Ok(())
    }

    /// Sends one GET under `deadline`, following at most [`MAX_REDIRECTS`]
    /// hops and validating each hop like the first.
    ///
    /// Each hop is a fresh request that names no credential, and the client
    /// has no cookie store, so a redirect to another origin carries nothing
    /// the previous hop received.
    async fn get(&self, url: &Url, deadline: Duration) -> Result<reqwest::Response> {
        let request = async {
            let mut current = url.clone();
            for _ in 0..=MAX_REDIRECTS {
                self.validate_url(&current)?;
                let response = self.http.get(current.clone()).send().await?;
                if !response.status().is_redirection() {
                    return Ok(response);
                }
                let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                else {
                    bail!("the upstream redirected without a Location");
                };
                current = current
                    .join(location)
                    .context("the upstream redirected to an unusable Location")?;
            }
            bail!("the upstream redirected more than {MAX_REDIRECTS} times")
        };
        tokio::time::timeout(deadline, request)
            .await
            .unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "the upstream exceeded its {deadline:?} timeout"
                ))
            })
    }
}

impl Fetcher for HttpFetcher {
    async fn document(&self, url: &Url, max: u64) -> Result<Option<Vec<u8>>> {
        let read = async {
            let mut response = self.get(url, CONTROL_TIMEOUT).await?;
            let status = response.status();
            if status == reqwest::StatusCode::NOT_FOUND {
                return Ok(None);
            }
            ensure!(status.is_success(), "the upstream answered {status}");
            if let Some(length) = response.content_length() {
                ensure!(length <= max, "the upstream document is too large");
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                ensure!(
                    body.len() as u64 + chunk.len() as u64 <= max,
                    "the upstream document is too large"
                );
                body.extend_from_slice(&chunk);
            }
            Ok(Some(body))
        };
        tokio::time::timeout(CONTROL_TIMEOUT, read)
            .await
            .unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "the upstream exceeded its control-request timeout"
                ))
            })
    }

    async fn install(
        &self,
        url: &Url,
        max: u64,
        sink: &mut (dyn AsyncWrite + Unpin + Send),
    ) -> Result<()> {
        let copy = async {
            let mut response = self.get(url, INSTALLER_TIMEOUT).await?;
            let status = response.status();
            ensure!(status.is_success(), "the upstream answered {status}");
            if let Some(length) = response.content_length() {
                ensure!(
                    length <= max,
                    "the installer is larger than the {max} byte limit"
                );
            }
            while let Some(chunk) = response.chunk().await? {
                sink.write_all(&chunk).await?;
            }
            Ok(())
        };
        tokio::time::timeout(INSTALLER_TIMEOUT, copy)
            .await
            .unwrap_or_else(|_| {
                Err(anyhow::anyhow!(
                    "the installer download exceeded its {INSTALLER_TIMEOUT:?} timeout"
                ))
            })
    }
}

fn url(text: &str) -> Result<Url> {
    Url::parse(text).with_context(|| format!("cannot build the upstream URL {text}"))
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn shown(path: &Path) -> String {
    escape_text(&path.display().to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use neha_crypto::release_manifest::{ReleaseArtifact, SigningKey, sign_manifest};
    use serde_json::json;

    use super::*;

    const TEST_SIGNING_SEED: [u8; 32] = [7_u8; 32];
    const OTHER_SIGNING_SEED: [u8; 32] = [9_u8; 32];
    const UPSTREAM: &str = "https://github.com/suraciii/neha/releases";
    const VERSION: &str = "2026.12.1";
    const DMG: &str = "Neha-2026.12.1-mac-arm64.dmg";
    const EXE: &str = "Neha-Setup-2026.12.1.exe";
    const APK: &str = "Neha-2026.12.1-release.apk";
    const ALL: [&str; 3] = [DMG, EXE, APK];

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xml:lang="en-US">
  <id>tag:github.com,2008:https://github.com/suraciii/neha/releases</id>
  <link type="text/html" rel="alternate" href="https://github.com/suraciii/neha/releases"/>
  <link type="application/atom+xml" rel="self" href="https://github.com/suraciii/neha/releases.atom"/>
  <title>Release notes from neha</title>
  <entry>
    <id>tag:github.com,2008:Repository/1/v2026.12.2-beta.1</id>
    <link rel="alternate" type="text/html" href="https://github.com/suraciii/neha/releases/tag/v2026.12.2-beta.1"/>
    <title>Neha 2027.1.0</title>
    <content type="html">&lt;p&gt;Fixes &lt;a href="https://github.com/suraciii/neha/releases/tag/v2099.1.1"&gt;everything&lt;/a&gt;&lt;/p&gt;</content>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/v2026.12.1</id>
    <link rel="alternate" type="text/html" href="https://github.com/suraciii/neha/releases/tag/v2026.12.1"/>
    <title>Release 2026.12.1</title>
    <content type="html">notes</content>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/nightly-20261220</id>
    <link rel="alternate" type="text/html" href="https://github.com/suraciii/neha/releases/tag/nightly-20261220"/>
    <title>Nightly</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/v2026.12.0-beta.3</id>
    <link rel="self" type="application/atom+xml" href="https://github.com/suraciii/neha/releases/tag/v2026.12.0-beta.3.atom"/>
    <link rel="alternate" type="text/html" href="https://github.com/suraciii/neha/releases/tag/v2026.12.0-beta.3"/>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/v2026.12.10</id>
    <link rel="alternate" type="text/html" href="https://github.com/suraciii/neha/releases/tag/v2026.12.10/extra"/>
  </entry>
</feed>
"#;

    fn test_signing_key() -> SigningKey {
        SigningKey::from_bytes(&TEST_SIGNING_SEED)
    }

    fn test_verifying_key() -> VerifyingKey {
        test_signing_key().verifying_key()
    }

    fn calver(text: &str) -> CalVer {
        CalVer::from_str(text).expect("a version")
    }

    fn digest_of(bytes: &[u8]) -> Digest {
        Digest {
            sha256: hex_digest(&Sha256::digest(bytes)),
            size: bytes.len() as u64,
        }
    }

    fn asset_body(filename: &str) -> Vec<u8> {
        format!("bytes of {filename}\n").into_bytes()
    }

    /// Validated options for a temporary directory, the official upstream, and
    /// the given platforms.
    fn options(dir: &Path, platforms: &str, keep_old: bool) -> SyncOptions {
        SyncOptions::new(
            dir.to_path_buf(),
            Some(VERSION),
            None,
            Some(platforms),
            UPSTREAM,
            keep_old,
        )
        .expect("valid options")
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("the directory")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    /// Serves fixed documents by URL path; a missing path is a 404.
    struct MemoryFetcher {
        files: BTreeMap<String, Vec<u8>>,
        requested: Mutex<Vec<String>>,
    }

    impl MemoryFetcher {
        /// A complete release: every installer, a `manifest.json` naming
        /// `manifest_names`, and an `android-latest.json`.
        fn release(manifest_names: &[&str]) -> Self {
            let mut files = BTreeMap::new();
            let mut artifacts = BTreeMap::new();
            for slot in ClientDownloadPlatform::ALL {
                let filename = slot.filename(VERSION);
                let body = asset_body(&filename);
                if manifest_names.contains(&filename.as_str()) {
                    artifacts.insert(
                        format!("client/{}", slot.slug()),
                        ReleaseArtifact {
                            filename: filename.clone(),
                            sha256: digest_of(&body).sha256,
                            size: body.len() as u64,
                        },
                    );
                }
                files.insert(Self::asset_path(&filename), body);
            }
            let apk = asset_body(APK);
            files.insert(
                Self::asset_path("android-latest.json"),
                serde_json::to_vec(&json!({
                    "version": VERSION,
                    "versionCode": 260120099,
                    "minSdk": 26,
                    "apk": APK,
                    "size": apk.len(),
                    "sha256": digest_of(&apk).sha256,
                }))
                .expect("the Android feed"),
            );
            let manifest = ReleaseManifest {
                version: VERSION.to_owned(),
                build_id: "abc123".to_owned(),
                channel_version: 29,
                min_channel_version: 27,
                published_at: "2026-12-22T00:00:00Z".to_owned(),
                artifacts,
            };
            let signature =
                sign_manifest(&manifest, &test_signing_key()).expect("the manifest signature");
            files.insert(
                Self::asset_path("manifest.json"),
                serde_json::to_vec(&manifest).expect("the manifest"),
            );
            files.insert(
                Self::asset_path("manifest.json.sig"),
                format!("{signature}\n").into_bytes(),
            );
            Self {
                files,
                requested: Mutex::new(Vec::new()),
            }
        }

        fn asset_path(filename: &str) -> String {
            format!("/suraciii/neha/releases/download/v{VERSION}/{filename}")
        }

        fn requested(&self) -> Vec<String> {
            self.requested.lock().expect("the request log").clone()
        }
    }

    impl Fetcher for MemoryFetcher {
        async fn document(&self, url: &Url, max: u64) -> Result<Option<Vec<u8>>> {
            self.requested
                .lock()
                .expect("the request log")
                .push(url.path().to_owned());
            let Some(body) = self.files.get(url.path()) else {
                return Ok(None);
            };
            ensure!(
                body.len() as u64 <= max,
                "the upstream document is too large"
            );
            Ok(Some(body.clone()))
        }

        async fn install(
            &self,
            url: &Url,
            max: u64,
            sink: &mut (dyn AsyncWrite + Unpin + Send),
        ) -> Result<()> {
            // The declared length is only a pre-check; the sink enforces the cap.
            let _ = max;
            self.requested
                .lock()
                .expect("the request log")
                .push(url.path().to_owned());
            let Some(body) = self.files.get(url.path()) else {
                bail!("the upstream answered 404 Not Found");
            };
            let (first, rest) = body.split_at(body.len() / 2);
            sink.write_all(first).await?;
            sink.write_all(rest).await?;
            Ok(())
        }
    }

    #[test]
    fn the_feed_is_read_through_tag_links_only_and_a_channel_picks_its_newest() {
        let versions = feed_versions(FEED, UPSTREAM);
        let spelled: Vec<String> = versions.iter().map(ToString::to_string).collect();
        assert_eq!(
            spelled,
            ["2026.12.2-beta.1", "2026.12.1", "2026.12.0-beta.3"],
            "titles, content links, non-CalVer tags, and inexact tag links are ignored"
        );
        assert_eq!(Channel::Stable.newest(&versions), Some(calver("2026.12.1")));
        assert_eq!(
            Channel::Beta.newest(&versions),
            Some(calver("2026.12.2-beta.1")),
            "the Beta channel takes the newest release, Beta or not"
        );
        assert!(
            feed_versions(FEED, "https://mirror.example.com/neha/releases").is_empty(),
            "a feed whose links point elsewhere names nothing"
        );
        assert_eq!(
            Channel::Stable.newest(&[calver("2026.12.0-beta.3")]),
            None,
            "a feed with only Betas has no stable release"
        );
        let mixed = [
            calver("2026.12.1"),
            calver("2026.12.2-beta.1"),
            calver("2026.12.2"),
        ];
        assert_eq!(Channel::Beta.newest(&mixed), Some(calver("2026.12.2")));
        assert_eq!(Channel::Stable.newest(&mixed), Some(calver("2026.12.2")));
    }

    #[test]
    fn a_self_closing_content_element_keeps_its_entry() {
        let entry = |version: &str, content: &str| {
            format!(
                "<entry><id>tag:github.com,2008:Repository/1/v{version}</id>\
                 <link rel=\"alternate\" href=\"{UPSTREAM}/tag/v{version}\"/>{content}</entry>"
            )
        };
        let feed = [
            "<feed>",
            // No body, closed in its own opening tag.
            &entry("2026.12.3", "<content type=\"html\"/>"),
            // A slash after the last quote still closes the element...
            &entry("2026.12.4", "<content xml:base=\"https://github.com/\"/>"),
            // ...while one inside the attribute value does not.
            &entry(
                "2026.12.5",
                "<content xml:base=\"https://github.com/\">notes</content>",
            ),
            // An element that never closes still drops its entry.
            &entry("2026.12.6", "<content type=\"html\">unterminated"),
            "</feed>",
        ]
        .join("\n");
        let spelled: Vec<String> = feed_versions(&feed, UPSTREAM)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            spelled,
            ["2026.12.3", "2026.12.4", "2026.12.5"],
            "a self-closing content element keeps its entry; an unterminated one drops it"
        );
    }

    #[tokio::test]
    async fn a_channel_resolves_its_version_from_the_feed_and_an_empty_feed_is_an_error() {
        let mut fetcher = MemoryFetcher::release(&ALL);
        // The same feed served under a mirror: its links still name GitHub.
        for path in ["/suraciii/neha/releases.atom", "/neha/releases.atom"] {
            fetcher
                .files
                .insert(path.to_owned(), FEED.as_bytes().to_vec());
        }
        for (channel, expected) in [
            (Channel::Stable, "2026.12.1"),
            (Channel::Beta, "2026.12.2-beta.1"),
        ] {
            let version = resolve_version(
                VersionRequest::Channel(channel),
                UPSTREAM,
                &fetcher,
                Limits::default(),
            )
            .await
            .expect("a resolved version");
            assert_eq!(version, calver(expected));
        }
        assert_eq!(
            fetcher.requested(),
            [
                "/suraciii/neha/releases.atom",
                "/suraciii/neha/releases.atom"
            ]
        );
        let error = resolve_version(
            VersionRequest::Channel(Channel::Beta),
            "https://mirror.example.com/neha/releases",
            &fetcher,
            Limits::default(),
        )
        .await
        .expect_err("the feed names nothing under another upstream");
        assert!(
            error.to_string().contains("names no beta release"),
            "{error}"
        );
        let error = resolve_version(
            VersionRequest::Channel(Channel::Beta),
            UPSTREAM,
            &MemoryFetcher::release(&ALL),
            Limits::default(),
        )
        .await
        .expect_err("a missing feed");
        assert!(error.to_string().contains("does not exist"), "{error}");
    }

    #[tokio::test]
    async fn a_channel_falls_back_to_cdn_json_pointer_when_atom_feed_is_absent() {
        let cdn = "https://dl.example.com/releases";
        let mut fetcher = MemoryFetcher::release(&ALL);
        fetcher.files.insert(
            "/releases/latest/stable.json".to_owned(),
            br#"{"schema_version":1,"channel":"stable","version":"2026.12.4"}"#.to_vec(),
        );
        fetcher.files.insert(
            "/releases/latest/beta.json".to_owned(),
            br#"{"schema_version":1,"channel":"beta","version":"2026.12.5-beta.1"}"#.to_vec(),
        );
        let stable = resolve_version(
            VersionRequest::Channel(Channel::Stable),
            cdn,
            &fetcher,
            Limits::default(),
        )
        .await
        .expect("stable pointer resolves");
        assert_eq!(stable, calver("2026.12.4"));

        let beta = resolve_version(
            VersionRequest::Channel(Channel::Beta),
            cdn,
            &fetcher,
            Limits::default(),
        )
        .await
        .expect("beta pointer resolves");
        assert_eq!(beta, calver("2026.12.5-beta.1"));

        fetcher.files.insert(
            "/releases/latest/stable.json".to_owned(),
            br#"{"version":"2026.12.5-beta.1"}"#.to_vec(),
        );
        let error = resolve_version(
            VersionRequest::Channel(Channel::Stable),
            cdn,
            &fetcher,
            Limits::default(),
        )
        .await
        .expect_err("stable must reject beta pointer");
        assert!(
            error.to_string().contains("incompatible version"),
            "{error}"
        );
    }

    #[test]
    fn the_version_defaults_to_this_build_only_on_a_release_build() {
        // A release build's own version is the default.
        assert_eq!(
            VersionRequest::resolve_for_build(None, None, true, "2026.12.1")
                .expect("this build's version"),
            VersionRequest::Exact(calver("2026.12.1"))
        );
        assert_eq!(
            VersionRequest::resolve_for_build(None, None, true, "2026.12.1-beta.2")
                .expect("a Beta release build"),
            VersionRequest::Exact(calver("2026.12.1-beta.2"))
        );
        // A development build's version names no published release, so it is
        // refused in favour of the flags that name one.
        let error = VersionRequest::resolve_for_build(None, None, false, "2026.12.1")
            .expect_err("a development build has no default version");
        let message = error.to_string();
        assert!(
            message.contains("development build")
                && message.contains("2026.12.1")
                && message.contains("--version")
                && message.contains("--channel"),
            "{message}"
        );
        // Either flag still decides on either kind of build.
        assert_eq!(
            VersionRequest::resolve_for_build(Some("2026.12.2"), None, false, "2026.12.1")
                .expect("--version"),
            VersionRequest::Exact(calver("2026.12.2"))
        );
        assert_eq!(
            VersionRequest::resolve_for_build(None, Some(Channel::Stable), false, "2026.12.1")
                .expect("--channel"),
            VersionRequest::Channel(Channel::Stable)
        );
        // The real entry point follows the build it was compiled into.
        let actual = VersionRequest::resolve(None, None);
        if build_info::is_release_build() {
            assert_eq!(
                actual.expect("a release build's version"),
                VersionRequest::Exact(calver(build_info::APP_VERSION))
            );
        } else {
            assert!(actual.is_err(), "a development build names no release");
        }
    }

    #[test]
    fn the_version_flag_refuses_anything_the_release_script_refuses() {
        assert_eq!(
            VersionRequest::resolve(Some("2026.12.1-beta.2"), None).expect("a Beta"),
            VersionRequest::Exact(calver("2026.12.1-beta.2"))
        );
        assert_eq!(
            VersionRequest::resolve(None, Some(Channel::Beta)).expect("a channel"),
            VersionRequest::Channel(Channel::Beta)
        );
        for raw in ["v2026.12.1", "2026.13.1", "2026.12.01", "latest", ""] {
            let error = VersionRequest::resolve(Some(raw), None).expect_err("refused");
            assert!(
                error.to_string().starts_with("--version was refused: "),
                "{raw:?}: {error}"
            );
        }
    }

    #[test]
    fn platforms_and_upstream_are_validated_before_any_request() {
        assert_eq!(
            platform_list("android, macos-arm64").expect("a platform list"),
            vec![
                ClientDownloadPlatform::MacosArm64,
                ClientDownloadPlatform::Android
            ]
        );
        for list in ["smartphone", "android,android", ""] {
            assert!(platform_list(list).is_err(), "{list:?} must be refused");
        }
        assert_eq!(
            validate_upstream(" https://github.com/suraciii/neha/releases/ ")
                .expect("the upstream"),
            UPSTREAM
        );
        for raw in [
            "",
            "http://github.com/suraciii/neha/releases",
            "https://user:secret@github.com/suraciii/neha/releases",
            "https://github.com/suraciii/neha/releases?ref=1",
            "https://github.com/suraciii/neha/releases#top",
            "https://github.com/\nreleases",
            "/releases",
            "https://github.com",
        ] {
            assert!(validate_upstream(raw).is_err(), "{raw:?} must be refused");
        }
    }

    #[test]
    fn a_missing_or_symlinked_directory_is_refused_and_never_created() {
        let root = tempfile::tempdir().expect("a temporary directory");
        let missing = root.path().join("downloads");
        // A named version keeps the build's own, which a test build does not
        // carry, out of what this test is about.
        let error = SyncOptions::new(missing.clone(), Some(VERSION), None, None, UPSTREAM, false)
            .expect_err("a missing directory");
        assert!(error.to_string().contains("cannot inspect"), "{error}");
        assert!(!missing.exists(), "a mistyped --dir is never created");
        #[cfg(unix)]
        {
            let real = root.path().join("real");
            fs::create_dir(&real).expect("a directory");
            let link = root.path().join("link");
            std::os::unix::fs::symlink(&real, &link).expect("a symbolic link");
            let error = SyncOptions::new(link, Some(VERSION), None, None, UPSTREAM, false)
                .expect_err("a symbolic link");
            assert!(error.to_string().contains("symbolic link"), "{error}");
            SyncOptions::new(real, Some(VERSION), None, None, UPSTREAM, false)
                .expect("a directory");
        }
    }

    #[tokio::test]
    async fn a_sync_downloads_verifies_publishes_and_removes_earlier_versions() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let outside = tempfile::tempdir().expect("a temporary directory");
        for kept in ["manifest.json", "notes.txt", "Neha-2027.1.0-release.apk"] {
            fs::write(dir.path().join(kept), "stale").expect("a leftover");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            outside.path(),
            dir.path().join("Neha-2026.11.1-release.apk"),
        )
        .expect("a symbolic link");
        for old in [
            "Neha-2026.11.1-mac-arm64.dmg",
            "Neha-2026.12.0-beta.3-release.apk",
        ] {
            fs::write(dir.path().join(old), "earlier").expect("an earlier installer");
        }
        let fetcher = MemoryFetcher::release(&ALL);
        let report = sync(
            &options(dir.path(), "macos-arm64,android", false),
            &fetcher,
            Limits::default(),
            &test_verifying_key(),
        )
        .await
        .expect("a sync");

        let mut expected = vec![
            "Neha-2026.12.1-mac-arm64.dmg",
            "Neha-2026.12.1-release.apk",
            "Neha-2027.1.0-release.apk",
            "manifest.json",
            "notes.txt",
        ];
        #[cfg(unix)]
        expected.push("Neha-2026.11.1-release.apk");
        expected.sort();
        assert_eq!(
            listing(dir.path()),
            expected,
            "the two installers are in place, the earlier regular files are gone, and the newer version, the unrelated files, and the symbolic link stay"
        );
        assert_eq!(
            fs::read(dir.path().join(DMG)).expect("the installer"),
            asset_body(DMG)
        );
        assert_eq!(
            fs::read(dir.path().join(APK)).expect("the installer"),
            asset_body(APK)
        );
        assert!(report.failed_slots.is_empty() && report.cleanup_errors.is_empty());
        let text = report.lines.join("\n");
        for expected in [
            "Version 2026.12.1 from https://github.com/suraciii/neha/releases",
            "macos-arm64  Neha-2026.12.1-mac-arm64.dmg  downloaded",
            "android      Neha-2026.12.1-release.apk  downloaded",
            "sha256 verified",
            "Removed Neha-2026.11.1-mac-arm64.dmg (an earlier macos-arm64).",
            "Removed Neha-2026.12.0-beta.3-release.apk (an earlier android).",
        ] {
            assert!(
                text.contains(expected),
                "{expected:?} missing from:\n{text}"
            );
        }
        let bodies = fetcher
            .requested()
            .iter()
            .filter(|path| path.ends_with(".dmg") || path.ends_with(".apk"))
            .count();
        assert_eq!(bodies, 2, "exactly the requested installers were fetched");
    }

    #[tokio::test]
    async fn keep_old_leaves_earlier_versions_in_place() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        fs::write(dir.path().join("Neha-2026.11.1-release.apk"), "earlier")
            .expect("an earlier installer");
        let fetcher = MemoryFetcher::release(&ALL);
        let report = sync(
            &options(dir.path(), "android", true),
            &fetcher,
            Limits::default(),
            &test_verifying_key(),
        )
        .await
        .expect("a sync");
        assert_eq!(
            listing(dir.path()),
            ["Neha-2026.11.1-release.apk", "Neha-2026.12.1-release.apk"]
        );
        assert!(report.lines.iter().any(|line| line.contains("--keep-old")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cleanup_failure_is_its_own_report_line_and_the_installer_stays() {
        use std::os::unix::fs::PermissionsExt as _;

        // Restores the directory for the temporary-directory cleanup, whatever
        // the test does meanwhile.
        struct Unlock(PathBuf);
        impl Drop for Unlock {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            }
        }

        let dir = tempfile::tempdir().expect("a temporary directory");
        // Both installers are already current, so the sync writes nothing and
        // only its cleanup runs; the earlier Android package is what it fails
        // to remove from a directory this process may only read.
        fs::write(dir.path().join(DMG), asset_body(DMG)).expect("the current installer");
        fs::write(dir.path().join(APK), asset_body(APK)).expect("the current installer");
        let earlier = dir.path().join("Neha-2026.11.1-release.apk");
        fs::write(&earlier, "earlier").expect("an earlier installer");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500))
            .expect("a read-only directory");
        let _unlock = Unlock(dir.path().to_path_buf());
        // The premise: this process cannot remove from the directory. A
        // privileged runner can, and then there is nothing to assert here.
        let removable_while_locked = fs::remove_file(&earlier).is_ok();
        if removable_while_locked {
            fs::write(&earlier, "earlier").expect("the earlier installer again");
            eprintln!("skipped: this runner removes files from a 0o500 directory as root");
            return;
        }

        let fetcher = MemoryFetcher::release(&ALL);
        let report = sync(
            &options(dir.path(), "macos-arm64,android", false),
            &fetcher,
            Limits::default(),
            &test_verifying_key(),
        )
        .await
        .expect("a sync");
        assert!(report.failed_slots.is_empty(), "{:?}", report.failed_slots);
        assert_eq!(
            report.cleanup_errors.len(),
            1,
            "{:?}",
            report.cleanup_errors
        );
        assert!(
            report.cleanup_errors[0].contains("Neha-2026.11.1-release.apk"),
            "{}",
            report.cleanup_errors[0]
        );
        assert!(
            report.lines.iter().any(|line| {
                line.contains("Earlier installer left in place")
                    && line.contains("Neha-2026.11.1-release.apk")
            }),
            "the failure is printed, naming the file: {:?}",
            report.lines
        );
        assert!(
            earlier.is_file(),
            "an installer that cannot be removed stays in place"
        );
    }

    #[test]
    fn the_closing_summary_names_each_problem_without_counting_what_succeeded() {
        let platforms = ClientDownloadPlatform::ALL.len();
        finish(&Report::default(), platforms).expect("nothing was skipped");

        // A failed cleanup alone: every platform synced, so none is counted.
        let mut report = Report::default();
        report
            .cleanup_errors
            .push("cannot remove Neha-2026.11.1-release.apk: denied".to_owned());
        let error = finish(&report, platforms).expect_err("a failed cleanup fails the command");
        let message = error.to_string();
        assert!(
            message.starts_with("1 earlier installer(s) could not be removed;"),
            "{message}"
        );
        assert!(
            !message.contains(&format!("0 of {platforms} platforms")),
            "{message}"
        );

        // A skipped platform alone, then both problems in one summary.
        let mut report = Report::default();
        report.failed_slots.push(ClientDownloadPlatform::Android);
        let error = finish(&report, platforms).expect_err("a skipped platform fails the command");
        assert!(
            error
                .to_string()
                .starts_with(&format!("1 of {platforms} platforms could not be synced;")),
            "{error}"
        );
        report
            .cleanup_errors
            .push("cannot read /srv/downloads: denied".to_owned());
        let error = finish(&report, platforms).expect_err("both problems fail the command");
        assert!(
            error.to_string().starts_with(&format!(
                "1 of {platforms} platforms could not be synced and 1 earlier installer(s) could \
                 not be removed;"
            )),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_installer_that_already_matches_is_not_downloaded_again() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        fs::write(dir.path().join(APK), asset_body(APK)).expect("the current installer");
        let mut fetcher = MemoryFetcher::release(&ALL);
        fetcher
            .files
            .remove(&MemoryFetcher::asset_path(APK))
            .expect("the fixture");
        let report = sync(
            &options(dir.path(), "android", false),
            &fetcher,
            Limits::default(),
            &test_verifying_key(),
        )
        .await
        .expect("a sync");
        assert!(
            report
                .lines
                .iter()
                .any(|line| line.contains("already current"))
        );
        assert!(
            !fetcher.requested().iter().any(|path| path.ends_with(APK)),
            "the body was never requested"
        );
    }

    #[tokio::test]
    async fn a_failed_download_removes_the_partial_file_and_keeps_the_earlier_version() {
        let earlier = "Neha-2026.11.1-release.apk";
        for case in ["corrupted", "truncated", "limit", "missing"] {
            let dir = tempfile::tempdir().expect("a temporary directory");
            fs::write(dir.path().join(earlier), "earlier").expect("an earlier installer");
            let mut fetcher = MemoryFetcher::release(&ALL);
            let mut limits = Limits::default();
            match case {
                "corrupted" => {
                    fetcher
                        .files
                        .get_mut(&MemoryFetcher::asset_path(APK))
                        .expect("the body")[0] ^= 1
                }
                "truncated" => {
                    let body = fetcher
                        .files
                        .get_mut(&MemoryFetcher::asset_path(APK))
                        .expect("the body");
                    body.truncate(body.len() - 1);
                }
                "limit" => limits.max_installer_bytes = asset_body(APK).len() as u64 - 1,
                "missing" => {
                    fetcher
                        .files
                        .remove(&MemoryFetcher::asset_path(APK))
                        .expect("the body");
                }
                _ => unreachable!("every case is covered"),
            }
            let report = sync(
                &options(dir.path(), "android", false),
                &fetcher,
                limits,
                &test_verifying_key(),
            )
            .await
            .expect("a sync reports per platform");
            assert_eq!(
                report.failed_slots,
                [ClientDownloadPlatform::Android],
                "{case}"
            );
            assert_eq!(
                listing(dir.path()),
                [earlier],
                "{case}: the earlier installer stays and no partial file is left"
            );
            assert_eq!(
                fs::read_to_string(dir.path().join(earlier)).expect("the earlier installer"),
                "earlier",
                "{case}"
            );
            let line = report
                .lines
                .iter()
                .find(|line| line.contains("skipped: "))
                .expect("a skipped line");
            match case {
                "corrupted" => assert!(
                    line.contains("does not match the release SHA-256"),
                    "{case}: {line}"
                ),
                "truncated" => assert!(
                    line.contains("bytes but the release names"),
                    "{case}: {line}"
                ),
                "limit" => assert!(
                    line.contains("exceeds the release's size"),
                    "{case}: {line}"
                ),
                "missing" => assert!(line.contains("404 Not Found"), "{case}: {line}"),
                _ => unreachable!("every case is covered"),
            }
        }
    }

    #[tokio::test]
    async fn a_slot_without_a_digest_in_the_signed_manifest_is_skipped_without_falling_back_to_android_latest()
     {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let fetcher = MemoryFetcher::release(&[EXE]);
        let report = sync(
            &options(dir.path(), "macos-arm64,android,windows-x64", false),
            &fetcher,
            Limits::default(),
            &test_verifying_key(),
        )
        .await
        .expect("a sync");
        assert_eq!(
            listing(dir.path()),
            [EXE],
            "only the installer named in the signed manifest is written"
        );
        assert_eq!(
            report.failed_slots,
            [
                ClientDownloadPlatform::MacosArm64,
                ClientDownloadPlatform::Android
            ]
        );
        assert!(
            !fetcher
                .requested()
                .iter()
                .any(|path| path.ends_with("android-latest.json")),
            "sync must never consult unsigned android-latest.json"
        );
        let text = report.lines.join("\n");
        assert!(
            text.contains(
                "macos-arm64  Neha-2026.12.1-mac-arm64.dmg  skipped: manifest.json names no digest"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "android      Neha-2026.12.1-release.apk  skipped: manifest.json names no digest"
            ),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_missing_manifest_signature_fails_closed_without_writing_any_installer() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let earlier = "Neha-2026.11.1-release.apk";
        fs::write(dir.path().join(earlier), "earlier").expect("an earlier installer");
        let mut fetcher = MemoryFetcher::release(&ALL);
        fetcher
            .files
            .remove(&MemoryFetcher::asset_path("manifest.json.sig"))
            .expect("the signature fixture");

        let error = sync(
            &options(dir.path(), "macos-arm64,windows-x64,android", false),
            &fetcher,
            Limits::default(),
            &test_verifying_key(),
        )
        .await
        .expect_err("a missing manifest signature must fail closed");
        assert!(
            error.to_string().contains("manifest.json.sig"),
            "error should name manifest.json.sig: {error}"
        );
        assert_eq!(
            listing(dir.path()),
            [earlier],
            "nothing is written and earlier installers stay untouched"
        );
        assert!(
            !fetcher
                .requested()
                .iter()
                .any(|path| path.ends_with("android-latest.json")
                    || path.ends_with(".dmg")
                    || path.ends_with(".exe")
                    || path.ends_with(".apk")),
            "no installer or unsigned metadata may be requested after signature failure: {:?}",
            fetcher.requested()
        );
    }

    #[tokio::test]
    async fn a_tampered_manifest_or_forged_signature_fails_closed_without_falling_back() {
        let earlier = "Neha-2026.11.1-release.apk";
        for case in [
            "tampered-manifest",
            "forged-signature",
            "malformed-signature",
            "version-mismatch",
        ] {
            let dir = tempfile::tempdir().expect("a temporary directory");
            fs::write(dir.path().join(earlier), "earlier").expect("an earlier installer");
            let mut fetcher = MemoryFetcher::release(&ALL);
            match case {
                "tampered-manifest" => {
                    let bytes = fetcher
                        .files
                        .get(&MemoryFetcher::asset_path("manifest.json"))
                        .expect("the manifest");
                    let mut manifest = parse_manifest(bytes).expect("valid manifest");
                    manifest
                        .artifacts
                        .get_mut("client/android")
                        .expect("android entry")
                        .sha256 = "00".repeat(32);
                    fetcher.files.insert(
                        MemoryFetcher::asset_path("manifest.json"),
                        serde_json::to_vec(&manifest).expect("tampered manifest"),
                    );
                }
                "forged-signature" => {
                    let bytes = fetcher
                        .files
                        .get(&MemoryFetcher::asset_path("manifest.json"))
                        .expect("the manifest");
                    let manifest = parse_manifest(bytes).expect("valid manifest");
                    let other_key = SigningKey::from_bytes(&OTHER_SIGNING_SEED);
                    let forged = sign_manifest(&manifest, &other_key).expect("forged signature");
                    fetcher.files.insert(
                        MemoryFetcher::asset_path("manifest.json.sig"),
                        forged.into_bytes(),
                    );
                }
                "malformed-signature" => {
                    fetcher.files.insert(
                        MemoryFetcher::asset_path("manifest.json.sig"),
                        b"not-a-valid-signature".to_vec(),
                    );
                }
                "version-mismatch" => {
                    let bytes = fetcher
                        .files
                        .get(&MemoryFetcher::asset_path("manifest.json"))
                        .expect("the manifest");
                    let mut manifest = parse_manifest(bytes).expect("valid manifest");
                    manifest.version = "2026.12.0".to_owned();
                    let signed =
                        sign_manifest(&manifest, &test_signing_key()).expect("signed manifest");
                    fetcher.files.insert(
                        MemoryFetcher::asset_path("manifest.json"),
                        serde_json::to_vec(&manifest).expect("manifest bytes"),
                    );
                    fetcher.files.insert(
                        MemoryFetcher::asset_path("manifest.json.sig"),
                        signed.into_bytes(),
                    );
                }
                _ => unreachable!("every case is covered"),
            }

            let error = sync(
                &options(dir.path(), "android,windows-x64", false),
                &fetcher,
                Limits::default(),
                &test_verifying_key(),
            )
            .await
            .expect_err("unverified manifest must fail closed");
            assert_eq!(
                listing(dir.path()),
                [earlier],
                "{case}: directory must stay untouched (error: {error})"
            );
            assert!(
                !fetcher
                    .requested()
                    .iter()
                    .any(|path| path.ends_with("android-latest.json")
                        || path.ends_with(".exe")
                        || path.ends_with(".apk")),
                "{case}: must never fall back to android-latest.json or fetch installers: {:?}",
                fetcher.requested()
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlink_at_the_destination_is_replaced_and_never_followed() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("a temporary directory");
        let outside = tempfile::tempdir().expect("a temporary directory");
        let target = outside.path().join("target.apk");
        fs::write(&target, "outside").expect("the link's target");
        std::os::unix::fs::symlink(&target, dir.path().join(APK)).expect("a symbolic link");
        let fetcher = MemoryFetcher::release(&ALL);
        sync(
            &options(dir.path(), "android", false),
            &fetcher,
            Limits::default(),
            &test_verifying_key(),
        )
        .await
        .expect("a sync");
        let published = fs::symlink_metadata(dir.path().join(APK)).expect("the installer");
        assert!(
            published.is_file(),
            "the link itself is replaced by the installer"
        );
        assert_eq!(
            fs::read(dir.path().join(APK)).expect("the installer"),
            asset_body(APK)
        );
        assert_eq!(
            published.permissions().mode() & 0o777,
            0o644,
            "the Deployment can read it as another user"
        );
        assert_eq!(
            fs::read_to_string(&target).expect("the link's target"),
            "outside",
            "the link's target is untouched"
        );
    }

    #[test]
    fn the_digest_of_a_regular_file_ignores_everything_else() {
        let root = tempfile::tempdir().expect("a temporary directory");
        let file = root.path().join("installer");
        fs::write(&file, b"abc").expect("a file");
        assert_eq!(digest_of_regular_file(&file), Some(digest_of(b"abc")));
        #[cfg(unix)]
        {
            let link = root.path().join("link");
            std::os::unix::fs::symlink(&file, &link).expect("a symbolic link");
            assert_eq!(
                digest_of_regular_file(&link),
                None,
                "a link is not followed"
            );
        }
        assert_eq!(
            digest_of_regular_file(root.path()),
            None,
            "a directory is not an installer"
        );
        assert_eq!(digest_of_regular_file(&root.path().join("missing")), None);
    }

    #[test]
    fn sync_parses_its_flags() {
        use crate::cli::{Cli, Top};
        use clap::Parser as _;

        let cli = Cli::try_parse_from([
            "neha",
            "downloads",
            "sync",
            "--dir",
            "/data/downloads",
            "--channel",
            "beta",
            "--platforms",
            "android",
            "--keep-old",
            "--multi-space",
        ])
        .expect("`neha downloads sync` parses");
        let Top::Downloads {
            command:
                DownloadsCommand::Sync {
                    dir,
                    version,
                    channel,
                    platforms,
                    upstream,
                    keep_old,
                    multi_space,
                },
        } = cli.command
        else {
            panic!("`neha downloads sync` parses");
        };
        assert_eq!(dir, PathBuf::from("/data/downloads"));
        assert_eq!(channel, Some(Channel::Beta));
        assert_eq!(platforms.as_deref(), Some("android"));
        assert_eq!(upstream, DEFAULT_UPSTREAM);
        assert!(keep_old);
        assert!(multi_space, "the flag reaches the egress composition");
        assert_eq!(version, None);
        assert!(
            Cli::try_parse_from([
                "neha",
                "downloads",
                "sync",
                "--dir",
                "/d",
                "--version",
                VERSION,
                "--channel",
                "beta"
            ])
            .is_err(),
            "--version and --channel are exclusive"
        );
        assert!(
            Cli::try_parse_from([
                "neha",
                "downloads",
                "sync",
                "--dir",
                "/d",
                "--channel",
                "nightly"
            ])
            .is_err(),
            "only stable and beta are channels"
        );
        assert!(
            Cli::try_parse_from(["neha", "downloads", "sync"]).is_err(),
            "--dir is required"
        );
    }

    /// A loopback HTTP server that answers each request path from a script.
    struct TinyHttp {
        addr: SocketAddr,
        hits: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    enum Reply {
        Found(Vec<u8>),
        Moved(String),
    }

    impl TinyHttp {
        fn start(script: BTreeMap<String, Reply>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
            listener
                .set_nonblocking(true)
                .expect("a nonblocking listener");
            let addr = listener.local_addr().expect("the bound address");
            let hits = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let thread = {
                let hits = Arc::clone(&hits);
                let stop = Arc::clone(&stop);
                thread::spawn(move || serve(listener, script, hits, stop))
            };
            Self {
                addr,
                hits,
                stop,
                thread: Some(thread),
            }
        }

        fn url(&self, path: &str) -> Url {
            Url::parse(&format!("http://{}{path}", self.addr)).expect("a loopback URL")
        }

        fn hits(&self) -> Vec<String> {
            self.hits.lock().expect("the hit log").clone()
        }
    }

    impl Drop for TinyHttp {
        fn drop(&mut self) {
            self.stop.store(true, AtomicOrdering::SeqCst);
            // Wake the accept loop so it notices the stop flag.
            let _ = TcpStream::connect(self.addr);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn serve(
        listener: TcpListener,
        script: BTreeMap<String, Reply>,
        hits: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
    ) {
        while !stop.load(AtomicOrdering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(accepted) => accepted,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::park_timeout(Duration::from_millis(5));
                    continue;
                }
                Err(_) => break,
            };
            let Some(path) = read_request(&mut stream) else {
                continue;
            };
            hits.lock().expect("the hit log").push(path.clone());
            let response = match script.get(&path) {
                Some(Reply::Found(body)) => {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    ) + &String::from_utf8_lossy(body)
                }
                Some(Reply::Moved(location)) => format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                ),
                None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_owned(),
            };
            let _ = stream.write_all(response.as_bytes());
        }
    }

    /// The request line's path, or `None` for a connection that carries no
    /// request.
    fn read_request(stream: &mut TcpStream) -> Option<String> {
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let path = match (
            line.split_whitespace().next(),
            line.split_whitespace().nth(1),
        ) {
            (Some("GET"), Some(path)) => path.to_owned(),
            _ => return None,
        };
        loop {
            let mut header = String::new();
            match reader.read_line(&mut header) {
                Ok(0) | Err(_) => break,
                Ok(_) if header == "\r\n" => break,
                Ok(_) => {}
            }
        }
        Some(path)
    }

    fn loopback_fetcher(strict: bool) -> HttpFetcher {
        let security = SecurityPolicy {
            allow_private_endpoints: !strict,
            ..SecurityPolicy::default()
        };
        HttpFetcher::build(security, true).expect("the loopback fixture")
    }

    #[tokio::test]
    async fn a_redirect_is_followed_and_every_hop_is_requested_through_the_client() {
        let server = TinyHttp::start(BTreeMap::from([
            ("/start".to_owned(), Reply::Moved("/final".to_owned())),
            ("/final".to_owned(), Reply::Found(b"release notes".to_vec())),
        ]));
        let fetcher = loopback_fetcher(false);
        let document = fetcher
            .document(&server.url("/start"), 1024)
            .await
            .expect("the redirected document");
        assert_eq!(document.as_deref(), Some(b"release notes".as_slice()));
        assert_eq!(server.hits(), ["/start", "/final"]);
        assert_eq!(
            fetcher
                .document(&server.url("/missing"), 1024)
                .await
                .expect("a 404 is not an error"),
            None
        );
    }

    #[tokio::test]
    async fn a_redirect_leaving_the_fixture_is_refused_before_it_is_requested() {
        let server = TinyHttp::start(BTreeMap::from([
            (
                "/elsewhere".to_owned(),
                Reply::Moved("http://10.0.0.1/latest".to_owned()),
            ),
            (
                "/credentials".to_owned(),
                Reply::Moved("http://user:pass@127.0.0.1:9/".to_owned()),
            ),
            ("/loop".to_owned(), Reply::Moved("/loop".to_owned())),
        ]));
        let fetcher = loopback_fetcher(true);
        for (path, reason) in [
            ("/elsewhere", "https"),
            ("/credentials", "credentials"),
            ("/loop", "more than 5 times"),
        ] {
            let error = fetcher
                .document(&server.url(path), 1024)
                .await
                .expect_err("a refused redirect");
            assert!(error.to_string().contains(reason), "{path}: {error}");
        }
        let hits = server.hits();
        assert_eq!(
            hits.iter().filter(|hit| *hit == "/loop").count(),
            6,
            "the initial request plus five hops"
        );
        assert_eq!(hits.len(), 8, "every refused hop was never requested");
    }

    /// The sync's egress must not be wider than the Deployment's own.
    ///
    /// A non-empty allowlist fails closed for private endpoints unless the
    /// Operator explicitly overrides it, exactly as a running Deployment does;
    /// reading only the override would leave the sync reaching hosts the
    /// Deployment refuses.
    fn outbound_for(
        multi_space: bool,
        allowlist: Vec<&str>,
        override_private: Option<bool>,
    ) -> SecurityPolicy {
        outbound_policy_from(OutboundEnv {
            deployment: DeploymentMode::Standalone,
            multi_space,
            allowlist: allowlist
                .into_iter()
                .map(|entry| neha::config::OutboundAllowEntry::parse(entry).expect("an entry"))
                .collect(),
            private_endpoints: override_private,
            proxy: None,
        })
        .expect("a policy")
    }

    #[test]
    fn an_allowlist_fails_closed_like_the_deployment_it_mirrors() {
        // A non-empty allowlist alone refuses every other private range, even
        // on a single-Space deployment whose own default allows them.
        let closed = outbound_for(false, vec!["10.20.0.0/16"], None);
        assert!(
            !closed.allow_private_endpoints,
            "an Operator allowlist fails closed unless the override says otherwise"
        );
        assert!(
            !closed.outbound_allowlist.is_empty(),
            "the listed range still travels"
        );

        // An explicit override still wins, which is the one case the Operator
        // asked for by name.
        assert!(outbound_for(false, vec!["10.20.0.0/16"], Some(true)).allow_private_endpoints);

        // No allowlist and no override keeps the single-Space default.
        assert!(outbound_for(false, Vec::new(), None).allow_private_endpoints);
    }

    #[test]
    fn a_multi_space_deployment_keeps_its_own_fail_closed_baseline() {
        // `DeploymentPolicy::resolve` starts a multi-Space deployment closed,
        // and the sync must start there too rather than from the single-Space
        // default - otherwise it would reach private hosts the Deployment next
        // to it refuses.
        assert!(!outbound_for(true, Vec::new(), None).allow_private_endpoints);
        // The override still opens it, as it does for the Deployment.
        assert!(outbound_for(true, Vec::new(), Some(true)).allow_private_endpoints);
        // An allowlist on a single-Space deployment fails closed too.
        assert!(!outbound_for(false, vec!["10.20.0.0/16"], None).allow_private_endpoints);
    }

    /// A Deployment started with `neha serve --multi-space` and no variable is
    /// still a multi-Space Deployment, so the sync must refuse private
    /// endpoints for it too. `run` passes the flag into `outbound_policy`,
    /// which ORs it with `NEHA_MULTI_SPACE` exactly as `neha serve` composes
    /// the two - neither input alone may leave the policy open.
    #[test]
    fn the_multi_space_switch_closes_the_policy_from_either_input() {
        assert!(
            !outbound_for(true, Vec::new(), None).allow_private_endpoints,
            "the flag alone must close the policy"
        );
        assert!(
            !outbound_for(true, Vec::new(), None).allow_private_endpoints,
            "the environment alone closes it the same way"
        );
        // With neither input the single-Space baseline applies, which is the
        // one case `neha serve` itself would also leave open.
        assert!(outbound_for(false, Vec::new(), None).allow_private_endpoints);
    }

    #[test]
    fn production_hops_need_https_and_obey_the_outbound_policy() {
        let local = HttpFetcher::new(SecurityPolicy::default()).expect("the client");
        let strict = HttpFetcher::new(SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        })
        .expect("the client");
        let public = Url::parse(
            "https://github.com/suraciii/neha/releases/download/v2026.12.1/manifest.json",
        )
        .expect("a URL");
        assert!(local.validate_url(&public).is_ok());
        assert!(strict.validate_url(&public).is_ok());
        for refused in [
            "http://github.com/x",
            "http://127.0.0.1:8080/releases",
            "https://user:pass@github.com/",
            "ftp://github.com/x",
        ] {
            let url = Url::parse(refused).expect("a URL");
            assert!(
                local.validate_url(&url).is_err(),
                "{refused} must be refused in production"
            );
        }
        for private in [
            "https://10.0.0.5/releases",
            "https://169.254.169.254/latest",
            "https://[::1]/",
        ] {
            let url = Url::parse(private).expect("a URL");
            assert!(
                strict.validate_url(&url).is_err(),
                "{private} must be refused under the strict policy"
            );
            assert!(
                local.validate_url(&url).is_ok(),
                "{private} is the Local-mode policy's own business"
            );
        }
    }
}
