//! The CLI's connection to one Space.

use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt as _, StreamExt as _};
use neha::diagnostics::scrub_error;
use neha::id::Id;
use neha::record::RunStatus;
use neha::surface::MessageSendResult;
use neha::surface::{ClientFrame, CommandCall, FileSummary, PROTOCOL_VERSION, ServerFrame};
use neha_computer_daemon::daemon::bot::open_upload_body;
use neha_space::channel::api::{
    ChannelAuthPoll, ChannelAuthStarted, ChannelSummary, ChannelsResponse, TelegramAuthStarted,
};
use neha_space_api::endpoints as space_api;
use neha_space_api::responses::RunShowResult;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

mod device_code;
pub mod ssh_upgrade;
pub(crate) use device_code::PollBudget;
pub use device_code::{
    DeviceLoginPoll, PairingPoll, StartedDeviceLogin, StartedPairing, poll_device_login,
    poll_pairing, start_device_login, start_pairing,
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How often the CLI asks a Space how a run is doing.
const RUN_POLL: Duration = Duration::from_millis(200);
/// How long the CLI waits for a run to end.
const RUN_TIMEOUT: Duration = Duration::from_secs(180);
/// The token a run's shell uses to reach its Space.
const BOT_TOKEN_ENV: &str = "NEHA_BOT_TOKEN";
/// The Space address a run's shell uses.
const BOT_SPACE_ENV: &str = "NEHA_SPACE_URL";
/// The Chat a run works in.
const BOT_CHAT_ENV: &str = "NEHA_CHAT";
/// The public Host a Bot's shell sends when an internal origin is not the
/// authority the Space's request guard expects.
const BOT_HOST_ENV: &str = "NEHA_BOT_HOST";
/// The shared context for a request that could not reach its Space.
pub(crate) const SPACE_UNREACHABLE: &str = "the Space could not be reached";
/// How long one channel API request may take.
const CHANNEL_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one channel QR poll may wait for iLink to report a scan.
const CHANNEL_POLL_TIMEOUT: Duration = Duration::from_secs(45);
/// A command the Space read and refused.
///
/// A refusal is the Space's answer, not a failure of the client or the
/// connection, so `neha` exits 2 for it and 1 for every other error. Scripts
/// can then tell "the Space said no" from "the command broke".
#[derive(Debug)]
pub struct SpaceRefusal {
    /// The stable error code the Space named.
    pub code: String,
    /// The sentence the Space gave the caller.
    pub message: String,
}

impl std::fmt::Display for SpaceRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the Space refused ({}): {}",
            self.code, self.message
        )
    }
}

impl std::error::Error for SpaceRefusal {}

/// The account the CLI acts as.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedIn {
    /// The account identifier.
    pub id: Id,
    /// The display name.
    pub display_name: String,
    /// Whether the account administers the Space.
    pub is_admin: bool,
    /// The role the account holds; a credential saved before roles existed
    /// reads `None`, and its Admin flag decides.
    #[serde(default)]
    pub role: Option<neha::role::Role>,
}

impl SignedIn {
    /// Returns the role the account holds in the Space.
    #[must_use]
    pub fn role(&self) -> neha::role::Role {
        self.role.unwrap_or({
            if self.is_admin {
                neha::role::Role::Owner
            } else {
                neha::role::Role::Member
            }
        })
    }
}

/// A selected Space connection derived from the saved Host credential.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Credential {
    /// The Space's base URL.
    pub url: String,
    /// The Host Session token admitted by the Space.
    pub token: String,
    /// The account.
    pub account: SignedIn,
    /// The deployment's Space identifier, absent for a single-Space save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// The Space address on the deployment, absent for a single-Space save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

static TARGET: std::sync::OnceLock<std::sync::Mutex<Option<String>>> = std::sync::OnceLock::new();

/// Narrows every later credential load to one saved Space.
pub fn set_target(target: Option<String>) {
    let lock = TARGET.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut current) = lock.lock() {
        *current = target;
    }
}

fn target() -> Option<String> {
    TARGET
        .get()
        .and_then(|lock| lock.lock().ok())
        .and_then(|current| current.clone())
}

/// Returns whether this command narrowed itself to one saved Space.
pub fn has_target() -> bool {
    target().is_some()
}

impl Credential {
    /// Loads the selected Space connection derived from the saved Host Session.
    pub fn load() -> Result<Self> {
        let host = crate::host::HostCredential::load()?;
        let selected = match target() {
            Some(target) => target,
            None => host
                .space_id
                .clone()
                .context("no Space selected; run `neha space use <address>`")?,
        };
        Self::from_host(&host, &selected)
    }

    /// Loads the selected Space connection, ignoring a command-scoped target.
    pub fn load_untargeted() -> Result<Self> {
        let host = crate::host::HostCredential::load()?;
        let selected = host
            .space_id
            .clone()
            .context("no Space selected; run `neha space use <address>`")?;
        Self::from_host(&host, &selected)
    }

    /// Builds one Space connection from the Deployment's authoritative Session.
    fn from_host(host: &crate::host::HostCredential, selected: &str) -> Result<Self> {
        let space = if host.space_id.as_deref() == Some(selected) {
            host.spaces.iter().find(|space| space.id == selected)
        } else {
            host.space(selected)
        }
        .with_context(|| format!("no saved Space named {selected}; run `neha space list`"))?;
        let role = match space.role.as_deref() {
            Some("owner") => neha::role::Role::Owner,
            Some("admin") => neha::role::Role::Admin,
            _ => neha::role::Role::Member,
        };
        Ok(Self {
            url: space.url.clone(),
            token: host.token.clone(),
            account: SignedIn {
                id: space
                    .local_user_id
                    .as_deref()
                    .map(str::parse)
                    .transpose()
                    .context("the saved Account identifier is invalid")?
                    .unwrap_or(host.account.id),
                display_name: host.account.display_name.clone(),
                is_admin: matches!(role, neha::role::Role::Owner | neha::role::Role::Admin),
                role: Some(role),
            },
            space_id: Some(space.id.clone()),
            address: Some(space.address.clone()),
        })
    }
}

/// Returns the canonical origin used to compare two saved Space URLs.
fn canonical_origin(url: &str) -> String {
    reqwest::Url::parse(url.trim()).map_or_else(
        |_| url.trim_end_matches('/').to_owned(),
        |url| url.origin().ascii_serialization(),
    )
}

/// The context only authenticated User requests add to an unreachable error.
fn space_unreachable(credential: &Credential) -> String {
    format!(
        "{SPACE_UNREACHABLE} at {}",
        canonical_origin(&credential.url)
    )
}

/// Adds selected-Space recovery advice to an unreachable authenticated request.
pub(crate) fn selected_space_failure(error: anyhow::Error) -> anyhow::Error {
    let message = format!("{error:#}");
    if !message.contains(SPACE_UNREACHABLE) {
        return error;
    }
    let Ok(credential) = Credential::load() else {
        return error;
    };
    if !message.contains(&space_unreachable(&credential)) {
        return error;
    }
    let account: String = credential
        .account
        .display_name
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    error.context(format!(
        "the selected Space is {} as {}, but it could not be reached; another terminal may have selected a different Space. \
         Run `neha space list` to list saved Spaces, then `neha space use <address or url>` to switch back",
        credential.url, account
    ))
}

/// Writes a secret file only this machine user can read, atomically.
///
/// The directory is made 0700 and the file 0600, and the file moves into place
/// whole, so a reader never sees a partly written or world-readable secret.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    restrict(parent, 0o700)?;
    let name = path.file_name().map_or_else(
        || "neha".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    // A unique name in the destination directory keeps this write from
    // colliding with (or deleting) a file another owner left there. The
    // named temporary file removes only itself when the write fails.
    let mut temporary = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .tempfile_in(parent)
        .with_context(|| format!("cannot create a temporary file beside {}", path.display()))?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(path)
        .map_err(|error| error.error)
        .with_context(|| format!("cannot move the file to {}", path.display()))?;
    restrict(path, 0o600)?;
    sync_parent_directory(path)
}

/// Makes a rename durable by syncing the directory that holds the file.
///
/// Windows has no portable way to open a directory for this; the file's own
/// contents are still synced before the rename.
#[cfg(unix)]
fn sync_parent_directory(path: &Path) -> Result<()> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Ok(());
    };
    let directory =
        fs::File::open(parent).with_context(|| format!("cannot open {}", parent.display()))?;
    match directory.sync_all() {
        Ok(()) => Ok(()),
        // Some platforms refuse to sync a directory. The file's own bytes and
        // the rename were already synced; only the metadata ordering is left
        // to the platform's ordinary flush.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error).with_context(|| format!("cannot sync {}", parent.display())),
    }
}

/// Makes a rename durable by syncing the directory that holds the file.
#[cfg(not(unix))]
fn sync_parent_directory(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
pub(crate) fn restrict(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .with_context(|| format!("cannot restrict {}", path.display()))
}

#[cfg(not(unix))]
pub(crate) fn restrict(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

/// Returns an HTTP client targeting `url`, pinning `*.localhost` to loopback.
fn space_http_client(url: &str) -> Result<reqwest::Client> {
    neha_computer_daemon::daemon::resolve_localhost_subdomain(
        crate::direct::with_gate_cookie(reqwest::Client::builder(), url),
        url,
    )
    .build()
    .context("cannot build the Space HTTP client")
}

/// Returns the account the Space currently signs this credential in as.
///
/// A role can change while the CLI keeps its credential, so whoami asks the
/// Space instead of trusting the account saved at sign-in.
pub async fn me(credential: &Credential) -> Result<SignedIn> {
    let url = credential.url.trim_end_matches('/');
    let response = space_http_client(url)?
        .get(format!("{url}{}", space_api::ME))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;
    let body: Value = accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;

    serde_json::from_value(body).context("the Space's account does not fit")
}

/// Returns the answer when the Space accepted the request, or names why it refused.
async fn accepted(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    // The Space chooses these strings, and the CLI prints the error; a
    // control character must not reach the terminal.
    let code = scrub_error(body["code"].as_str().unwrap_or("error"));
    let message = scrub_error(
        body["message"]
            .as_str()
            .or(status.canonical_reason())
            .unwrap_or("no message"),
    );
    bail!("the Space refused ({code}): {message}");
}

/// One channel login start's body.
#[derive(Serialize)]
struct ChannelAuthStartBody {
    /// The Bot the connection posts to, when the User chose one.
    #[serde(skip_serializing_if = "Option::is_none")]
    target_bot_id: Option<Id>,
}

/// One channel setting change; an absent field keeps the stored value.
#[derive(Serialize)]
struct ChannelPatchBody<'a> {
    /// The new target Bot, when the change names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    target_bot_id: Option<Id>,
    /// The new sync mode, when the change names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    sync_mode: Option<&'a str>,
    /// Whether to clear the target and follow the Primary Bot again.
    #[serde(skip_serializing_if = "Option::is_none")]
    follow_primary: Option<bool>,
}

/// Returns a request client whose deadline bounds one channel API exchange.
fn channel_client(url: &str, timeout: Duration) -> Result<reqwest::Client> {
    neha_computer_daemon::daemon::resolve_localhost_subdomain(
        crate::direct::with_gate_cookie(reqwest::Client::builder().timeout(timeout), url),
        url,
    )
    .build()
    .context("cannot build the channel HTTP client")
}

/// Lists the signed-in User's channel connections.
pub async fn channels(credential: &Credential) -> Result<ChannelsResponse> {
    let url = credential.url.trim_end_matches('/');
    let response = channel_client(url, CHANNEL_REQUEST_TIMEOUT)?
        .get(format!("{url}{}", space_api::CHANNELS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's channel list is not JSON")
}

/// Starts one channel QR login and returns the code to show.
pub async fn channel_auth_start(
    credential: &Credential,
    target_bot: Option<Id>,
) -> Result<ChannelAuthStarted> {
    let url = credential.url.trim_end_matches('/');
    let response = channel_client(url, CHANNEL_REQUEST_TIMEOUT)?
        .post(format!("{url}{}", space_api::CHANNELS_WEIXIN_AUTH_START))
        .bearer_auth(&credential.token)
        .json(&ChannelAuthStartBody {
            target_bot_id: target_bot,
        })
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's channel login is not JSON")
}

/// Polls one channel QR login.
///
/// The Space waits for iLink to report a scan, so this call keeps a longer
/// deadline than the other channel requests.
pub async fn channel_auth_poll(credential: &Credential, auth: Id) -> Result<ChannelAuthPoll> {
    let url = credential.url.trim_end_matches('/');
    let response = channel_client(url, CHANNEL_POLL_TIMEOUT)?
        .get(format!(
            "{url}{}",
            space_api::channels_weixin_auth_by_auth(auth)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's channel login state is not JSON")
}

#[derive(Serialize)]
struct TelegramAuthStartBody<'a> {
    bot_token: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_bot_id: Option<Id>,
}

/// Starts one Telegram pairing session and returns the one-time deep link.
pub async fn channel_telegram_auth_start(
    credential: &Credential,
    bot_token: &str,
    target_bot: Option<Id>,
) -> Result<TelegramAuthStarted> {
    let url = credential.url.trim_end_matches('/');
    let response = channel_client(url, CHANNEL_REQUEST_TIMEOUT)?
        .post(format!("{url}{}", space_api::CHANNELS_TELEGRAM_AUTH_START))
        .bearer_auth(&credential.token)
        .json(&TelegramAuthStartBody {
            bot_token,
            target_bot_id: target_bot,
        })
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's Telegram pairing response is not JSON")
}

/// Polls one Telegram pairing session.
pub async fn channel_telegram_auth_poll(
    credential: &Credential,
    auth: Id,
) -> Result<ChannelAuthPoll> {
    let url = credential.url.trim_end_matches('/');
    let response = channel_client(url, CHANNEL_POLL_TIMEOUT)?
        .get(format!(
            "{url}{}",
            space_api::channels_telegram_auth_by_auth(auth)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's Telegram pairing state is not JSON")
}

/// Changes one connection's target Bot, its sync mode, or both.
pub async fn channel_patch(
    credential: &Credential,
    kind: &str,
    target_bot: Option<Id>,
    follow_primary: Option<bool>,
    sync_mode: Option<&str>,
) -> Result<ChannelSummary> {
    let url = credential.url.trim_end_matches('/');
    let response = channel_client(url, CHANNEL_REQUEST_TIMEOUT)?
        .patch(format!("{url}{}", space_api::channels_by_kind(kind)))
        .bearer_auth(&credential.token)
        .json(&ChannelPatchBody {
            target_bot_id: target_bot,
            sync_mode,
            follow_primary,
        })
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's channel connection is not JSON")
}

/// Disconnects one of the signed-in User's channels and forgets its credentials.
pub async fn channel_disconnect(credential: &Credential, kind: &str) -> Result<()> {
    let url = credential.url.trim_end_matches('/');
    let response = channel_client(url, CHANNEL_REQUEST_TIMEOUT)?
        .delete(format!("{url}{}", space_api::channels_by_kind(kind)))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response).await?;
    Ok(())
}

/// Uploads one `.neha-bot` template file and returns its content digest.
///
/// The Space checks the size and stores the bytes under their SHA-256; the
/// commands that validate, preview, or import the template name that digest.
pub async fn upload_bot_template(credential: &Credential, bytes: &[u8]) -> Result<String> {
    let url = credential.url.trim_end_matches('/');
    let response = space_http_client(url)?
        .post(format!("{url}{}", space_api::BOT_TEMPLATE_FILES))
        .bearer_auth(&credential.token)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/vnd.neha.bot-template+json",
        )
        .body(bytes.to_vec())
        .send()
        .await
        .context(space_unreachable(credential))?;
    let answer: Value = accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's template upload answer is not JSON")?;
    answer
        .get("file")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .context("the Space did not name the uploaded template file")
}

/// Downloads one stored `.neha-bot` template file by its digest.
pub async fn download_bot_template(credential: &Credential, digest: &str) -> Result<Vec<u8>> {
    if !neha::file::is_sha256(digest) {
        bail!("the template file identifier is not a SHA-256 digest");
    }
    let url = credential.url.trim_end_matches('/');
    let response = space_http_client(url)?
        .get(format!(
            "{url}{}",
            space_api::bot_template_files_by_digest(digest)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;
    let response = accepted_session(response).await?;
    let bytes = response
        .bytes()
        .await
        .context("the Space's template file answer was cut short")?;

    Ok(bytes.to_vec())
}

/// Accepts a pairing answer without reflecting the Space's own text.
///
/// A pairing request carries the machine's token and poll secret, and the CLI
/// prints errors. The Space's body can reflect either value, so only this
/// build's status words reach the terminal.
pub(super) async fn accepted_pairing(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let outcome = match status {
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
            "the Space refused the pairing"
        }
        reqwest::StatusCode::NOT_FOUND => "the Space does not know this pairing",
        _ if status.is_server_error() => "the Space failed the pairing request",
        _ => "the Space refused the pairing",
    };
    bail!("{outcome} (HTTP {})", status.as_u16());
}

/// The pairing a Space gives a Local Computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedComputer {
    /// The Computer the Space created for this machine.
    pub computer: String,
    /// The credential this machine serves the Space with.
    pub credential: String,
}

/// Starts a no-redirect HTTP client builder targeting `url`, pinning
/// `*.localhost` to loopback and skipping native TLS root loading when `url` is
/// plain `http://` on a loopback host with no ambient HTTP proxy (redirects are
/// disabled so TLS can never be negotiated).
pub(crate) fn no_redirect_http_builder(url: &str) -> reqwest::ClientBuilder {
    let builder = neha_computer_daemon::daemon::resolve_localhost_subdomain(
        reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()),
        url,
    );
    let plain_loopback = reqwest::Url::parse(url).is_ok_and(|parsed| {
        parsed.scheme() == "http"
            && parsed
                .host_str()
                .is_some_and(neha_computer_daemon::daemon::is_loopback_host)
    });
    let has_http_proxy =
        std::env::var_os("HTTP_PROXY").is_some() || std::env::var_os("http_proxy").is_some();
    if plain_loopback && !has_http_proxy {
        builder.tls_certs_only(std::iter::empty())
    } else {
        builder
    }
}

/// Returns the HTTP client for local pairing exchanges.
///
/// Both exchanges carry secrets: the one-use ticket, and the machine's new
/// credential. A redirect would hand them to whatever origin the answer names,
/// so any redirect is a refusal. This milestone pairs only with a Space on this
/// machine, so a system proxy must not see the exchange either, and `*.localhost`
/// origins pin directly to loopback without relying on OS DNS.
fn local_pairing_client(space_url: &str) -> Result<reqwest::Client> {
    no_redirect_http_builder(space_url)
        .no_proxy()
        .build()
        .context("cannot build the pairing HTTP client")
}

/// The build facts a diagnostics report carries.
#[derive(Debug, Deserialize, Serialize)]
pub struct DiagnosticsBuild {
    /// The Space's package version.
    pub version: String,
    /// The schema version the store was built at.
    pub schema_version: u32,
    /// The wire protocol version.
    pub protocol_version: u16,
    /// The operating system.
    pub os: String,
    /// The CPU architecture.
    pub arch: String,
    /// Fields this CLI does not display, kept so `--json` still reports them.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The runtime facts a diagnostics report carries.
#[derive(Debug, Deserialize, Serialize)]
pub struct DiagnosticsRuntime {
    /// Whole seconds since the Space started.
    pub uptime_seconds: u64,
    /// `public` or `loopback`.
    pub address: String,
    /// `local` or `s3`.
    pub storage: String,
    /// Whether a Worker runtime is running.
    pub workers: bool,
    /// How often the catalog refreshes.
    pub catalog_refresh_hours: u64,
    /// Fields this CLI does not display, kept so `--json` still reports them.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The projection counts a diagnostics report carries.
#[derive(Debug, Deserialize, Serialize)]
pub struct DiagnosticsCounts {
    /// Accounts the Space holds.
    pub accounts: usize,
    /// Bots the Space holds.
    pub bots: usize,
    /// Chats the Space holds.
    pub chats: usize,
    /// Online and offline Computer counts.
    pub computers: std::collections::BTreeMap<String, usize>,
    /// Queued, running, and waiting Run counts.
    pub runs: std::collections::BTreeMap<String, usize>,
    /// Approvals still waiting.
    pub approvals_pending: usize,
    /// Fields this CLI does not display, kept so `--json` still reports them.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One recent Run in a diagnostics report.
#[derive(Debug, Deserialize, Serialize)]
pub struct DiagnosticsRun {
    /// The Run.
    pub run: Id,
    /// Its Bot.
    pub bot: Id,
    /// Its status.
    pub status: RunStatus,
    /// The cursor that queued it.
    pub queued_seq: neha::seq::Seq,
    /// Fields this CLI does not display, kept so `--json` still reports them.
    ///
    /// The Space reports when the Run started and what it used; the text view
    /// shows neither, so the report keeps them for `neha diagnostics --json`.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The configuration facts a diagnostics report carries.
#[derive(Debug, Deserialize, Serialize)]
pub struct DiagnosticsConfiguration {
    /// The log level, or `custom`.
    pub log: String,
    /// `json`, `text`, or `custom`.
    pub log_format: String,
    /// Whether metrics are enabled.
    pub metrics_enabled: bool,
    /// Fields this CLI does not display, kept so `--json` still reports them.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// The Admin's local diagnostics report.
#[derive(Debug, Deserialize, Serialize)]
pub struct DiagnosticsReport {
    /// The sentence explaining where the report comes from.
    pub notice: String,
    /// The build facts.
    pub build: DiagnosticsBuild,
    /// The runtime facts.
    pub runtime: DiagnosticsRuntime,
    /// The projection counts.
    pub counts: DiagnosticsCounts,
    /// The recent Runs, newest first.
    pub recent_runs: Vec<DiagnosticsRun>,
    /// The configuration facts.
    pub configuration: DiagnosticsConfiguration,
    /// Fields this CLI does not display, kept so `--json` still reports them.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Fetches the Admin's local diagnostics report.
pub async fn diagnostics(credential: &Credential) -> Result<DiagnosticsReport> {
    let response = space_http_client(&credential.url)?
        .get(format!("{}{}", credential.url, space_api::DIAGNOSTICS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's diagnostics report is not JSON")
}

/// Asks a signed-in Space for one local pairing ticket.
///
/// The ticket is normally in the file `neha serve` wrote. This path covers a
/// Space that started without an Admin: once a User has signed in, the CLI can
/// ask the Space for the ticket itself.
pub async fn request_ticket(space_url: &str, token: &str) -> Result<String> {
    let response = local_pairing_client(space_url)?
        .post(ticket_url(space_url))
        .bearer_auth(token)
        .send()
        .await
        .context(SPACE_UNREACHABLE)?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        bail!("{SESSION_ENDED}");
    }
    let body: Value = accepted_pairing(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;

    text_field(&body, "ticket")
}

/// Returns a fresh 32-byte URL-safe base64 secret.
pub(crate) fn random_secret() -> String {
    let mut bytes = [0_u8; 32];
    rand::Rng::fill_bytes(&mut rand::rng(), &mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Exchanges one local ticket for this machine's Computer and credential.
///
/// `name` is the machine's own name, and `workspace` is the Workspace root the
/// paired Computer serves; the Space records both with the Computer.
pub async fn pair_with_ticket(
    space_url: &str,
    ticket: &str,
    name: &str,
    workspace: &str,
) -> Result<PairedComputer> {
    let body: Value = accepted_pairing(
        local_pairing_client(space_url)?
            .post(pair_url(space_url))
            .json(&pair_body(ticket, name, workspace))
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
    )
    .await?
    .json()
    .await
    .context("the Space did not answer with JSON")?;

    Ok(PairedComputer {
        computer: text_field(&body, "computer")?,
        credential: text_field(&body, "credential")?,
    })
}

/// The URL a local ticket is issued at.
fn ticket_url(space_url: &str) -> String {
    format!(
        "{}{}",
        space_url.trim_end_matches('/'),
        space_api::COMPUTER_TICKET
    )
}

/// The URL a local ticket is exchanged at.
fn pair_url(space_url: &str) -> String {
    format!(
        "{}{}",
        space_url.trim_end_matches('/'),
        space_api::COMPUTER_PAIR
    )
}

/// The body a machine pairs with: the one-use ticket, the machine's name, and
/// the Workspace root it serves.
fn pair_body(ticket: &str, name: &str, workspace: &str) -> Value {
    serde_json::json!({"ticket": ticket, "name": name, "workspace": workspace})
}

/// A one-time pairing token a signed-in Space minted for another machine.
#[derive(Clone, PartialEq, Eq)]
pub struct PairToken {
    /// The secret the other machine pastes; it is shown once.
    pub token: String,
    /// How many seconds the token stays usable.
    pub expires_in: u64,
}

impl std::fmt::Debug for PairToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PairToken")
            .field("token", &"<redacted>")
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// The Space refused a pairing token, so it can never be used again.
#[derive(Debug, PartialEq, Eq)]
pub struct PairTokenRefused {
    /// The HTTP status the Space answered.
    pub status: u16,
    /// A local sentence; the Space's own answer is never reflected.
    pub reason: &'static str,
}

impl std::fmt::Display for PairTokenRefused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the Space refused the pairing token (HTTP {}): {}",
            self.status, self.reason
        )
    }
}

impl std::error::Error for PairTokenRefused {}

/// Asks a signed-in Space for a one-time pairing token.
///
/// The token is minted for the User the saved session belongs to; the machine
/// that redeems it sends its own name only through the redemption request.
pub async fn create_pair_token(credential: &Credential, name: Option<&str>) -> Result<PairToken> {
    let response = device_code::pairing_client(&credential.url)?
        .post(format!(
            "{}{}",
            credential.url.trim_end_matches('/'),
            space_api::COMPUTERS_PAIR_TOKEN
        ))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"name": name}))
        .send()
        .await
        .context(space_unreachable(credential))?;
    let status = response.status();
    if !status.is_success() {
        let message = match status {
            reqwest::StatusCode::UNAUTHORIZED => SESSION_ENDED.to_owned(),
            reqwest::StatusCode::BAD_REQUEST => {
                "the Space refused the pairing token request (HTTP 400); check --name".to_owned()
            }
            _ if status.is_server_error() => format!(
                "the Space failed to create a pairing token (HTTP {})",
                status.as_u16()
            ),
            _ => format!(
                "the Space refused to create a pairing token (HTTP {})",
                status.as_u16()
            ),
        };
        bail!(message);
    }
    let body: Value = response
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    let token = text_field(&body, "token")?;
    if !is_pairing_token(&token) {
        bail!("the Space answered with an unusable pairing token");
    }
    let expires_in = body["expires_in"].as_u64().unwrap_or(600).clamp(1, 3600);

    Ok(PairToken { token, expires_in })
}

/// Redeems a one-time pairing token for this machine's Computer and credential.
///
/// The machine sends the credential it generated; the Space stores only its
/// digest, so a retry with the same `request_id` and `credential` finds the
/// Computer the first attempt recorded instead of creating a second one. A
/// refusal is [`PairTokenRefused`] because the token cannot be used again;
/// every other error is transient and the same request may be retried.
pub async fn redeem_pair_token(
    space_url: &str,
    token: &str,
    request_id: &str,
    credential: &str,
    name: &str,
    workspace: &str,
) -> Result<PairedComputer> {
    let response = device_code::pairing_client(space_url)?
        .post(format!(
            "{}{}",
            space_url.trim_end_matches('/'),
            space_api::COMPUTER_PAIR_TOKEN
        ))
        .json(&serde_json::json!({
            "token": token,
            "request_id": request_id,
            "credential": credential,
            "name": name,
            "workspace": workspace,
        }))
        .send()
        .await
        .context(SPACE_UNREACHABLE)?;
    let status = response.status();
    if !status.is_success() {
        return Err(pair_token_failure(status));
    }
    let body: Value = response
        .json()
        .await
        .context("the Space did not answer with JSON")?;

    Ok(PairedComputer {
        computer: device_code::pairing_computer(&text_field(&body, "computer")?)?,
        credential: credential.to_owned(),
    })
}

/// Classifies a failed pairing-token redemption without reflecting its body.
///
/// A 400 or 401 means the token is spent or not usable, so retrying it can
/// never succeed; a rate limit, a busy Space, a server error, or a lost
/// connection leaves the exchange alive for a retry with the same request.
fn pair_token_failure(status: reqwest::StatusCode) -> anyhow::Error {
    let refused = |reason: &'static str| {
        anyhow::Error::new(PairTokenRefused {
            status: status.as_u16(),
            reason,
        })
    };
    match status {
        reqwest::StatusCode::UNAUTHORIZED => {
            refused("the pairing token is not valid or has expired")
        }
        reqwest::StatusCode::BAD_REQUEST => refused("the pairing request is not usable"),
        reqwest::StatusCode::FORBIDDEN => refused("the Space refused the pairing"),
        reqwest::StatusCode::TOO_MANY_REQUESTS => {
            anyhow::anyhow!("the Space is limiting pairing attempts; wait a minute and try again")
        }
        reqwest::StatusCode::SERVICE_UNAVAILABLE => {
            anyhow::anyhow!("the Space is busy with pairing; try again")
        }
        _ if status.is_server_error() => anyhow::anyhow!(
            "the Space failed the pairing request (HTTP {})",
            status.as_u16()
        ),
        _ if status.is_redirection() => {
            refused("the Space answered with a redirect, which pairing refuses")
        }
        _ => refused("the Space refused the pairing request"),
    }
}

/// Whether a value has the shape of a one-time pairing token this Space issues.
///
/// The Space mints 32 random bytes as URL-safe base64 without padding, 43
/// characters; checking the shape refuses a paste that lost part of the token
/// before any request carries it.
pub(crate) fn is_pairing_token(value: &str) -> bool {
    value.len() == 43
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// Reads a string field out of a Space's answer.
fn text_field(value: &Value, field: &str) -> Result<String> {
    Ok(value
        .get(field)
        .and_then(Value::as_str)
        .with_context(|| format!("the Space's answer has no {field}"))?
        .to_owned())
}

/// The short-lived session a Bot's shell has instead of a User credential.
#[derive(Clone, Debug)]
pub struct BotSession {
    url: String,
    token: String,
    chat: Option<Id>,
    /// The public Host an internal Space origin needs.
    host: Option<String>,
    /// The local bridge capability a direct daemon handed this shell.
    bridge: Option<neha_computer_daemon::daemon::BotBridge>,
    /// Bot credentials never travel through an environment proxy.
    client: reqwest::Client,
}

/// What a Bot's shell posted to its Chat.
pub struct BotPost {
    /// The Message the Space recorded.
    pub message: Id,
    /// The File the Message carries, when it carries one.
    pub file: Option<FileSummary>,
}

/// What a Bot's Page save wrote.
pub struct PageSaveResult {
    /// The Page.
    pub page: Id,
    /// The version it saved.
    pub version: u32,
    /// The Message that carries the Page Card, on the first save.
    pub message: Option<Id>,
}

/// The largest audio file one transcription call accepts (25 MiB).
pub const MAX_AUDIO_TRANSCRIBE_BYTES: u64 = 25 * 1024 * 1024;

/// One timed segment returned by audio transcription.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct AudioTranscriptSegment {
    /// Start offset from the beginning of the recording, in milliseconds.
    pub start_ms: u64,
    /// End offset from the beginning of the recording, in milliseconds.
    pub end_ms: u64,
    /// The text spoken during this segment.
    pub text: String,
}

/// One structured transcription answer from the Space.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct AudioTranscript {
    /// The raw transcript text.
    pub raw_text: String,
    /// The returned transcript text.
    pub text: String,
    /// The speech-to-text Model that answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The Provider label that served the Model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Detected or reported language code, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Reported audio duration in milliseconds, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Timed segments when `--timestamps` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segments: Option<Vec<AudioTranscriptSegment>>,
}

/// Options for one audio transcription call.
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioTranscribeOptions<'a> {
    /// Request segment-level timestamps when the Model supports them.
    pub timestamps: bool,
    /// Optional language hint (for example `en` or `zh`).
    pub language: Option<&'a str>,
    /// Optional speech-to-text Model name override.
    pub model_name: Option<&'a str>,
}

impl BotSession {
    /// Reads the environment a Bot's run injects, when this is such a shell.
    pub fn from_env() -> Result<Option<Self>> {
        let Some(token) = std::env::var_os(BOT_TOKEN_ENV).filter(|value| !value.is_empty()) else {
            return Ok(None);
        };
        let token = token
            .to_str()
            .context("NEHA_BOT_TOKEN is not valid UTF-8")?
            .to_owned();
        let url = std::env::var(BOT_SPACE_ENV)
            .context("NEHA_SPACE_URL is not set; a Bot's shell needs its Space address")?
            .trim_end_matches('/')
            .to_owned();
        let chat = match std::env::var(BOT_CHAT_ENV) {
            Ok(text) if !text.trim().is_empty() => Some(
                text.trim()
                    .parse()
                    .map_err(|error| anyhow::anyhow!("NEHA_CHAT is not a Chat id: {error}"))?,
            ),
            _ => None,
        };
        let host = std::env::var(BOT_HOST_ENV)
            .ok()
            .map(|host| host.trim().to_owned())
            .filter(|host| !host.is_empty());
        // A direct Local Computer's daemon hands its Bot shells the local
        // bridge origin and its gate cookie. Both bind to the exact bridge
        // origin; the bridge expects its own Host, not the public one.
        let bridge = neha_computer_daemon::daemon::BotBridge::from_env(&url);
        let host = if bridge.is_some() { None } else { host };

        let client = neha_computer_daemon::daemon::resolve_localhost_subdomain(
            reqwest::Client::builder().no_proxy(),
            &url,
        )
        .build()
        .context("cannot create the Bot's Space client")?;
        Ok(Some(Self {
            url,
            token,
            chat,
            host,
            bridge,
            client,
        }))
    }

    /// Returns the Chat to act in, which must be the token's Chat.
    pub fn chat(&self, chat: Option<Id>) -> Result<Id> {
        match (chat, self.chat) {
            (Some(chat), Some(bound)) if chat != bound => {
                bail!("this Bot's token is bound to Chat {bound}; it cannot act in another Chat")
            }
            (Some(chat), _) => Ok(chat),
            (None, Some(chat)) => Ok(chat),
            (None, None) => bail!("pass --chat; a Bot's shell does not name its Chat"),
        }
    }

    /// Builds one Bot request, naming the public Host when the deployment
    /// gives an internal origin.
    fn request(&self, method: reqwest::Method, url: String) -> reqwest::RequestBuilder {
        let bridge_cookie = self
            .bridge
            .as_ref()
            .and_then(|bridge| bridge.cookie_for_url(&url));
        let mut request = self.client.request(method, url);
        if let Some(cookie) = bridge_cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        if let Some(host) = &self.host {
            request = request.header(reqwest::header::HOST, host);
        }
        request
    }

    /// Uploads one File into the token's Chat.
    pub async fn upload(&self, path: &Path) -> Result<FileSummary> {
        let (body, len) = open_upload_body(path).await?;
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .with_context(|| format!("{} has no usable file name", path.display()))?;
        let response = self
            .request(
                reqwest::Method::POST,
                format!("{}{}", self.url, space_api::BOT_FILES),
            )
            .query(&[
                ("name", name),
                (
                    "media_type",
                    neha::file::media_type_for(&path.to_string_lossy()),
                ),
            ])
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .header(reqwest::header::CONTENT_LENGTH, len)
            .bearer_auth(&self.token)
            .body(body)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?;

        accepted(response)
            .await?
            .json()
            .await
            .context("the Space's answer does not describe a File")
    }

    /// Transcribes one audio file through the Space's speech-to-text Model.
    pub async fn transcribe_audio(
        &self,
        path: &Path,
        options: AudioTranscribeOptions<'_>,
    ) -> Result<AudioTranscript> {
        let (bytes, media_type) = read_audio_for_transcribe(path)?;
        let query = transcribe_query_params(options);
        let response = self
            .request(
                reqwest::Method::POST,
                format!("{}{}", self.url, space_api::BOT_AUDIO_TRANSCRIBE),
            )
            .query(&query)
            .header(reqwest::header::CONTENT_TYPE, media_type)
            .bearer_auth(&self.token)
            .body(bytes)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?;

        accepted(response)
            .await?
            .json()
            .await
            .context("the Space's transcription answer is not valid JSON")
    }

    /// Exports the Conversation bound to the Bot's run token as Markdown.
    pub async fn export_chat(&self) -> Result<Vec<u8>> {
        let response = self
            .request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::BOT_EXPORT),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?;
        let bytes = accepted(response)
            .await?
            .bytes()
            .await
            .context("the exported conversation could not be read")?;
        Ok(bytes.to_vec())
    }

    /// Saves one Page version, creating the Page when `page` is absent.
    pub async fn save_page(
        &self,
        path: &Path,
        title: Option<&str>,
        page: Option<Id>,
    ) -> Result<PageSaveResult> {
        let bytes = read_page_for_upload(path)?;
        let command = Id::new();
        let url = page.map_or_else(
            || format!("{}{}", self.url, space_api::BOT_PAGES),
            |page| format!("{}{}", self.url, space_api::bot_pages_by_page(page)),
        );
        let mut request = self
            .request(reqwest::Method::POST, url)
            .query(&[("command", command.to_string())])
            .header(reqwest::header::CONTENT_TYPE, "text/html; charset=utf-8")
            .bearer_auth(&self.token)
            .body(bytes);
        if let Some(title) = title {
            request = request.query(&[("title", title)]);
        }
        let response = accepted(request.send().await.context(SPACE_UNREACHABLE)?).await?;
        let value = response
            .json::<Value>()
            .await
            .context("the Space's answer does not describe a Page")?;
        let page = value["page"]
            .as_str()
            .and_then(|page| page.parse().ok())
            .context("the Space's answer has no Page id")?;
        let version = value["version"]
            .as_u64()
            .and_then(|version| u32::try_from(version).ok())
            .context("the Space's answer has no Page version")?;
        let message = value["message"]
            .as_str()
            .and_then(|message| message.parse().ok());

        Ok(PageSaveResult {
            page,
            version,
            message,
        })
    }

    /// Sends a Message, with an optional File, as the Bot.
    pub async fn send(
        &self,
        chat: Id,
        text: String,
        file: Option<&FileSummary>,
    ) -> Result<BotPost> {
        let mut body = serde_json::json!({"chat": chat, "text": text});
        if let Some(file) = file {
            body["file"] = serde_json::json!(file.id);
        }
        let response = accepted(
            self.request(
                reqwest::Method::POST,
                format!("{}{}", self.url, space_api::BOT_MESSAGES),
            )
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let value = response
            .json::<Value>()
            .await
            .context("the Space's answer does not describe a Message")?;
        let message = value["message"]
            .as_str()
            .and_then(|text| text.parse().ok())
            .context("the Space's answer has no Message id")?;

        Ok(BotPost {
            message,
            file: file.cloned(),
        })
    }

    /// Opens one File of the token's Chat for streaming download.
    pub async fn download(&self, file: Id) -> Result<(Option<String>, reqwest::Response)> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::bot_files_by_id(file)),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let name = response
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .and_then(disposition_name);

        Ok((name, response))
    }

    /// Lists readable Pages and Files in the token's Conversation or Board Library.
    pub async fn library(&self) -> Result<neha_space_api::responses::BoardLibraryResult> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::BOT_LIBRARY),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        response
            .json()
            .await
            .context("the Space's answer does not describe a Library")
    }

    /// Reads the Board or Group this Bot's shell is bound to.
    pub async fn board_read(
        &self,
        include_canvas: bool,
    ) -> Result<neha_space_api::responses::BotBoardReadResult> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::BOT_BOARD),
            )
            .query(&[("include_canvas", include_canvas)])
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        response
            .json()
            .await
            .context("the Space's answer does not describe a Board")
    }

    /// Lists the Tasks in the Container this Bot's shell is bound to.
    pub async fn task_list(&self) -> Result<neha_space_api::responses::BotTaskListResult> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::BOT_TASKS),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        response
            .json()
            .await
            .context("the Space's answer does not describe Tasks")
    }

    /// Reads one Task and the tail of its Thread.
    pub async fn task_get(
        &self,
        task: Id,
        tail: usize,
    ) -> Result<neha_space_api::responses::BotTaskReadResult> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::bot_tasks_by_task(task)),
            )
            .query(&[("tail", tail)])
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        response
            .json()
            .await
            .context("the Space's answer does not describe a Task")
    }

    /// Lists the Threads in the Container this Bot's shell is bound to.
    pub async fn thread_list(
        &self,
        limit: usize,
        before_seq: Option<neha::seq::Seq>,
    ) -> Result<neha_space_api::responses::BotThreadListResult> {
        let mut query = vec![("limit", limit.to_string())];
        if let Some(seq) = before_seq {
            query.push(("before_seq", seq.to_string()));
        }
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::BOT_THREADS),
            )
            .query(&query)
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        response
            .json()
            .await
            .context("the Space's answer does not describe Threads")
    }

    /// Reads the tail of one Thread in the Container this Bot's shell is bound to.
    pub async fn thread_read(
        &self,
        thread: Id,
        tail: usize,
        before_seq: Option<neha::seq::Seq>,
    ) -> Result<neha_space_api::responses::BotThreadReadResult> {
        let mut query = vec![("tail", tail.to_string())];
        if let Some(seq) = before_seq {
            query.push(("before_seq", seq.to_string()));
        }
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::bot_threads_by_thread(thread)),
            )
            .query(&query)
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        response
            .json()
            .await
            .context("the Space's answer does not describe a Thread")
    }

    /// Downloads one Page of the token's Conversation or Board Library.
    pub async fn download_page(&self, page: Id) -> Result<(Option<String>, Vec<u8>)> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}{}", self.url, space_api::bot_pages_by_page(page)),
            )
            .bearer_auth(&self.token)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?,
        )
        .await?;
        let name = response
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .and_then(disposition_name)
            .or_else(|| Some(format!("{page}.html")));
        let bytes = response
            .bytes()
            .await
            .context("the Space's answer was cut short")?;

        Ok((name, bytes.to_vec()))
    }
}

/// Uploads one File to a Chat and returns what the Space recorded.
///
/// The size is checked before anything leaves this machine, so a File the
/// Space cannot hold never starts an upload.
pub async fn upload_file(credential: &Credential, chat: Id, path: &Path) -> Result<FileSummary> {
    let (body, len) = open_upload_body(path).await?;
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .with_context(|| format!("{} has no usable file name", path.display()))?;
    let response = space_http_client(&credential.url)?
        .post(format!(
            "{}{}",
            credential.url,
            space_api::chats_by_chat_files(chat)
        ))
        .query(&[
            ("name", name),
            (
                "media_type",
                neha::file::media_type_for(&path.to_string_lossy()),
            ),
        ])
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .header(reqwest::header::CONTENT_LENGTH, len)
        .bearer_auth(&credential.token)
        .body(body)
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's answer does not describe a File")
}

/// Transcribes one audio file using the signed-in User's credential.
pub async fn transcribe_audio(
    credential: &Credential,
    path: &Path,
    options: AudioTranscribeOptions<'_>,
) -> Result<AudioTranscript> {
    let (bytes, media_type) = read_audio_for_transcribe(path)?;
    let query = transcribe_query_params(options);
    let response = space_http_client(&credential.url)?
        .post(format!("{}{}", credential.url, space_api::VOICE_TRANSCRIBE))
        .query(&query)
        .header(reqwest::header::CONTENT_TYPE, media_type)
        .bearer_auth(&credential.token)
        .body(bytes)
        .send()
        .await
        .context(space_unreachable(credential))?;

    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's transcription answer is not valid JSON")
}

/// Infers the MIME type for one supported transcription audio file.
pub(crate) fn audio_transcribe_media_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "m4a" | "mp4" => Some("audio/mp4"),
        "ogg" | "oga" => Some("audio/ogg"),
        "webm" => Some("audio/webm"),
        "aac" => Some("audio/aac"),
        _ => None,
    }
}

/// Reads an audio file bounded by [`MAX_AUDIO_TRANSCRIBE_BYTES`] and infers its
/// supported audio media type before uploading.
pub(crate) fn read_audio_for_transcribe(path: &Path) -> Result<(Vec<u8>, &'static str)> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a file", path.display());
    }
    if metadata.len() == 0 {
        bail!("{} is empty", path.display());
    }
    if metadata.len() > MAX_AUDIO_TRANSCRIBE_BYTES {
        bail!(
            "{} is {} bytes; audio transcription accepts at most 25 MiB per call—split long audio into shorter chunks (for example with ffmpeg) and transcribe each chunk",
            path.display(),
            metadata.len()
        );
    }
    let media_type = audio_transcribe_media_type(path).with_context(|| {
        format!(
            "unsupported audio format for {}; use mp3, wav, m4a, mp4, ogg, webm, or aac",
            path.display()
        )
    })?;
    let mut file =
        fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut bytes = Vec::new();
    use std::io::Read as _;
    file.by_ref()
        .take(MAX_AUDIO_TRANSCRIBE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("cannot read {}", path.display()))?;
    if bytes.is_empty() {
        bail!("{} is empty", path.display());
    }
    if bytes.len() as u64 > MAX_AUDIO_TRANSCRIBE_BYTES {
        bail!(
            "{} is over 25 MiB; audio transcription accepts at most 25 MiB per call—split long audio into shorter chunks (for example with ffmpeg) and transcribe each chunk",
            path.display()
        );
    }
    Ok((bytes, media_type))
}

fn transcribe_query_params(options: AudioTranscribeOptions<'_>) -> Vec<(&'static str, String)> {
    let mut params = vec![("details", "1".to_owned())];
    if options.timestamps {
        params.push(("timestamps", "1".to_owned()));
    }
    if let Some(language) = options.language.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(("language", language.to_owned()));
    }
    if let Some(model_name) = options.model_name.map(str::trim).filter(|s| !s.is_empty()) {
        params.push(("model_name", model_name.to_owned()));
    }
    params
}

/// Downloads a readable Chat's or Group's Markdown export.
pub async fn export_chat(credential: &Credential, chat: Id) -> Result<Vec<u8>> {
    let response = space_http_client(&credential.url)?
        .get(format!(
            "{}{}",
            credential.url,
            space_api::chats_by_chat_export(chat)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;

    let bytes = accepted_session(response)
        .await?
        .bytes()
        .await
        .context("the exported conversation could not be read")?;
    Ok(bytes.to_vec())
}

/// Opens one File for streaming download and returns the name the Space gave
/// it alongside the response stream.
///
/// The name is only a suggestion for a destination: the caller decides
/// whether it needs one, and an explicit path ignores it.
pub async fn download_file(
    credential: &Credential,
    file: Id,
) -> Result<(Option<String>, reqwest::Response)> {
    let response = accepted_session(
        space_http_client(&credential.url)?
            .get(format!(
                "{}{}",
                credential.url,
                space_api::files_by_id(file)
            ))
            .bearer_auth(&credential.token)
            .send()
            .await
            .context(space_unreachable(credential))?,
    )
    .await?;
    let name = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
        .and_then(disposition_name);

    Ok((name, response))
}

/// Downloads one Page as a signed-in User and returns its suggested filename
/// and raw HTML bytes.
pub async fn download_page(credential: &Credential, page: Id) -> Result<(Option<String>, Vec<u8>)> {
    let response = accepted_session(
        space_http_client(&credential.url)?
            .get(format!(
                "{}{}",
                credential.url,
                space_api::pages_by_page_download(page)
            ))
            .bearer_auth(&credential.token)
            .send()
            .await
            .context(space_unreachable(credential))?,
    )
    .await?;
    let name = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
        .and_then(disposition_name)
        .or_else(|| Some(format!("{page}.html")));
    let bytes = response
        .bytes()
        .await
        .context("the Space's answer was cut short")?;

    Ok((name, bytes.to_vec()))
}

/// Streams a live Space export archive from `GET /api/space/export` to `to`,
/// writing atomically via a temporary file in the destination directory.
pub async fn export_space(credential: &Credential, to: &Path) -> Result<()> {
    use std::io::Write as _;

    let response = space_http_client(&credential.url)?
        .get(format!("{}{}", credential.url, space_api::SPACE_EXPORT))
        .bearer_auth(&credential.token)
        .send()
        .await
        .context(space_unreachable(credential))?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN {
        bail!("only the Space Owner or an Admin can export this Space");
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        bail!("a Space export is already in progress; try again shortly");
    }
    let mut response = accepted_session(response).await?;
    let parent = to
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).with_context(|| {
        format!(
            "cannot create temporary export file in {}",
            parent.display()
        )
    })?;
    while let Some(chunk) = response
        .chunk()
        .await
        .context("the Space export stream was cut short")?
    {
        temp.write_all(&chunk)
            .with_context(|| format!("cannot write to {}", to.display()))?;
    }
    temp.flush()
        .with_context(|| format!("cannot flush {}", to.display()))?;
    temp.as_file()
        .sync_all()
        .with_context(|| format!("cannot sync {}", to.display()))?;
    temp.persist(to)
        .map_err(|error| error.error)
        .with_context(|| format!("cannot move export archive to {}", to.display()))?;
    Ok(())
}

/// Reads a Page HTML file for upload, refusing anything larger than
/// [`neha::record::MAX_PAGE_BYTES`] before buffering it into memory.
fn read_page_for_upload(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a file", path.display());
    }
    if metadata.len() > neha::record::MAX_PAGE_BYTES {
        bail!("a Page must be at most 2 MiB");
    }
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    if bytes.len() as u64 > neha::record::MAX_PAGE_BYTES {
        bail!("a Page must be at most 2 MiB");
    }
    Ok(bytes)
}

/// Reads the File name out of a `filename*=UTF-8''…` disposition parameter.
fn disposition_name(disposition: &str) -> Option<String> {
    let parameter = disposition.split(';').find(|part| {
        part.trim_start()
            .get(..9)
            .is_some_and(|name| name.eq_ignore_ascii_case("filename*"))
    })?;
    let encoded = parameter.split_once('=')?.1.trim();
    let (_charset, encoded) = encoded.split_once('\'')?;
    let (_language, encoded) = encoded.split_once('\'')?;
    percent_decode(encoded)
}

/// Decodes RFC 3986 percent-escapes into UTF-8 text.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let digits = bytes.get(index + 1..index + 3)?;
            let high = (digits[0] as char).to_digit(16)?;
            let low = (digits[1] as char).to_digit(16)?;
            decoded.push(u8::try_from(high * 16 + low).ok()?);
            index += 3;
        } else {
            decoded.push(byte);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Polls one run until it ends or waits for an approval, reporting each view,
/// and returns the last one.
///
/// The Space confirms the command that starts a run when it queues the run,
/// so the run's result comes from the record, not from that command.
pub async fn wait_for_run(
    credential: &Credential,
    run: Id,
    on_view: impl FnMut(&RunShowResult),
) -> Result<RunShowResult> {
    wait_for_run_within(credential, run, RUN_TIMEOUT, on_view).await
}

/// Polls one run until it ends, or until the caller takes one of its waits.
///
/// `on_waiting` sees each waiting view and returns whether the caller handles
/// that wait itself. A wait it leaves to another client keeps polling on the
/// same connection, and the deadline starts again from there, so a run waiting
/// for its screen needs no connection per poll and no User is too slow. The
/// wait lasts until the User gives the screen back or answers, so a
/// non-interactive `chat send` can keep running while a User holds the screen.
pub async fn wait_for_run_until(
    credential: &Credential,
    run: Id,
    on_view: impl FnMut(&RunShowResult),
    on_waiting: impl FnMut(&RunShowResult) -> bool,
) -> Result<RunShowResult> {
    wait_for_run_by(credential, run, RUN_TIMEOUT, on_view, on_waiting).await
}

/// Polls one run for at most `timeout`, and reports each view on the way.
///
/// The whole wait has one deadline: the connection, every frame, and every
/// pause between polls share the time that is left.
async fn wait_for_run_within(
    credential: &Credential,
    run: Id,
    timeout: Duration,
    on_view: impl FnMut(&RunShowResult),
) -> Result<RunShowResult> {
    wait_for_run_by(credential, run, timeout, on_view, |_| true).await
}

/// Polls one run until it ends or the caller takes a wait.
///
/// The initial connection and every poll share the deadline that `timeout`
/// sets; a wait the caller leaves to another client is polled again where it
/// stands, and starts the deadline again, because how long a User takes is not
/// a run that outlasted its wait.
async fn wait_for_run_by(
    credential: &Credential,
    run: Id,
    timeout: Duration,
    mut on_view: impl FnMut(&RunShowResult),
    mut on_waiting: impl FnMut(&RunShowResult) -> bool,
) -> Result<RunShowResult> {
    let mut deadline = tokio::time::Instant::now() + timeout;
    let mut socket = tokio::time::timeout(left(deadline, timeout)?, connect(credential))
        .await
        .map_err(|_| run_timeout(timeout))??;
    loop {
        let view = tokio::time::timeout(
            left(deadline, timeout)?,
            command_on_typed::<RunShowResult>(&mut socket, CommandCall::RunShow { run }),
        )
        .await
        .map_err(|_| run_timeout(timeout))??;
        on_view(&view);
        if matches!(
            view.status,
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
        ) {
            return Ok(view);
        }
        if view.status == RunStatus::Waiting {
            // A waiting run has not ended; the caller answers the wait it
            // takes, and asks again. It is reported like a terminal view so
            // the wait does not turn a decision into a timeout.
            if on_waiting(&view) {
                return Ok(view);
            }
            deadline = tokio::time::Instant::now() + timeout;
        }
        tokio::time::sleep(RUN_POLL.min(left(deadline, timeout)?)).await;
    }
}

/// Returns the time left before the deadline, or the error when it passed.
fn left(deadline: tokio::time::Instant, timeout: Duration) -> Result<Duration> {
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    if left.is_zero() {
        return Err(run_timeout(timeout));
    }

    Ok(left)
}

/// The error a run that outlasts the wait produces.
fn run_timeout(timeout: Duration) -> anyhow::Error {
    anyhow::anyhow!("the run did not end within {timeout:?}")
}

/// Runs one command on an open connection and returns its result.
async fn command_on(socket: &mut Socket, command: CommandCall) -> Result<Value> {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command,
            })?
            .into(),
        ))
        .await
        .context("cannot send the command")?;

    loop {
        let Some(message) = socket.next().await else {
            bail!("the Space closed the connection");
        };
        let message = message.context("the Space's stream failed")?;
        let Message::Text(text) = message else {
            continue;
        };
        match serde_json::from_str::<ServerFrame>(text.as_str()) {
            Ok(ServerFrame::Confirmed { result, .. }) => return Ok(result),
            Ok(ServerFrame::Error { code, message, .. }) => {
                return Err(anyhow::Error::new(SpaceRefusal {
                    code: code.to_string(),
                    message,
                }));
            }
            Ok(ServerFrame::ProtocolError { message, .. }) => {
                bail!("the Space could not read the command: {message}");
            }
            Ok(
                ServerFrame::Accepted { .. }
                | ServerFrame::Committed { .. }
                | ServerFrame::ComputerChanged { .. }
                | ServerFrame::BackgroundProcessesChanged { .. }
                | ServerFrame::DeferredWakeChanged { .. }
                | ServerFrame::WindowPreviewsChanged { .. }
                | ServerFrame::ReadStateChanged { .. }
                | ServerFrame::Event { .. }
                | ServerFrame::Snapshot { .. }
                | ServerFrame::Hello { .. }
                | ServerFrame::Heartbeat { .. },
            ) => {}
            Err(_) => bail!("the Space sent a frame this CLI does not understand"),
        }
    }
}

/// Runs one command and returns its declared result type.
///
/// The command's name is looked up in the Space's generated
/// `CommandResultMap`, and `T` must be the type that map declares. A call that
/// reads one command's answer as another command's type is refused before the
/// answer is decoded, so the CLI cannot drift from the wire surface.
pub async fn command_typed<T: DeserializeOwned>(
    credential: &Credential,
    command: CommandCall,
) -> Result<T> {
    let mut socket = connect(credential).await?;
    command_on_typed(&mut socket, command).await
}

/// Runs one command on an open connection and returns its declared result type.
pub(crate) async fn command_on_typed<T: DeserializeOwned>(
    socket: &mut Socket,
    command: CommandCall,
) -> Result<T> {
    check_declared_result::<T>(&command)?;
    let result = command_on(socket, command).await?;
    serde_json::from_value(result)
        .context("the Space's answer does not fit the command's declared result type")
}

/// Fails when `T` is not the result type the command's map entry declares.
fn check_declared_result<T: DeserializeOwned>(command: &CommandCall) -> Result<()> {
    let sent = serde_json::to_value(command).context("cannot read the command's name")?;
    let name = sent
        .get("name")
        .and_then(Value::as_str)
        .context("the command has no name")?;
    let declared = neha_space_api::responses::CommandResultMap::result_type(name)
        .with_context(|| format!("the command {name} has no declared result type"))?;
    let requested = std::any::type_name::<T>();
    if declared != requested {
        bail!("the {name} answer is {declared}, not {requested}");
    }
    Ok(())
}

/// Runs one `message_send` and returns its receipt.
pub async fn command_message_send(
    credential: &Credential,
    command: CommandCall,
) -> Result<MessageSendResult> {
    check_declared_result::<MessageSendResult>(&command)?;
    let mut socket = connect(credential).await?;
    command_on_typed(&mut socket, command).await
}

/// Maps the Space's HTTP origin to the command socket's scheme.
fn socket_url(url: &str) -> String {
    url.replacen("http://", "ws://", 1)
        .replacen("https://", "wss://", 1)
}

/// The answer a client gets when it presents a session the Space no longer
/// accepts, whether the request went over HTTP or the command socket.
pub(crate) const SESSION_ENDED: &str = "the session has ended; run `neha login` to sign in again";

/// Reads an answer to a request that carried a User's session.
///
/// Only a session request can be refused because its session ended. A sign-in,
/// a join, a pairing ticket, and a Bot's run token each answer 401 for a reason
/// of their own, and they keep the refusal the Space states.
async fn accepted_session(response: reqwest::Response) -> Result<reqwest::Response> {
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        bail!("{SESSION_ENDED}");
    }

    accepted(response).await
}

/// Turns a refused upgrade into the answer its status names.
///
/// The socket carries the session token, so a 401 means the session ended and
/// retrying the same credential cannot help; a network failure stays what it
/// is, because the Space may come back.
fn session_refused(error: &anyhow::Error) -> Option<anyhow::Error> {
    match neha_computer_daemon::daemon::http_status(error)? {
        status if status == tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED => {
            Some(anyhow::anyhow!(SESSION_ENDED))
        }
        _ => None,
    }
}

pub(crate) async fn connect(credential: &Credential) -> Result<Socket> {
    let url = socket_url(&credential.url);
    let mut request = format!("{url}{}", space_api::SOCKET)
        .into_client_request()
        .context("the Space URL is not usable")?;
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", credential.token)
            .parse()
            .context("the token is not usable")?,
    );
    if let Some(cookie) = crate::direct::gate_cookie_for_url(&credential.url) {
        request.headers_mut().insert(
            "cookie",
            cookie
                .parse()
                .context("the bridge gate cookie is not usable")?,
        );
    }
    let (mut socket, _) = neha_computer_daemon::daemon::connect_websocket(request, None, false)
        .await
        .map_err(|error| {
            let error = anyhow::Error::new(error);
            session_refused(&error).unwrap_or_else(|| error.context(space_unreachable(credential)))
        })?;
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: hello_capabilities(),
                time_zone: None,
                release: None,
            })?
            .into(),
        ))
        .await
        .context("cannot greet the Space")?;
    let Some(message) = socket.next().await else {
        bail!("the Space closed the connection");
    };
    let message = message.context("the Space's stream failed")?;
    let Message::Text(text) = message else {
        bail!("the Space did not greet the CLI");
    };
    match serde_json::from_str::<ServerFrame>(text.as_str()) {
        Ok(ServerFrame::Hello { version, .. }) if version == PROTOCOL_VERSION => Ok(socket),
        Ok(ServerFrame::ProtocolError { message, .. }) => {
            bail!("the Space disagreed on the protocol: {message}");
        }
        _ => bail!("the Space did not greet the CLI"),
    }
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    //! Fixtures and accessors the integration tests need from inside the client.

    use std::path::Path;
    use std::time::Duration;

    use anyhow::Context as _;
    use neha::id::Id;
    use serde_json::Value;

    use super::Credential;

    /// Maps a Space's HTTP origin to the command socket's scheme.
    pub fn socket_url(url: &str) -> String {
        super::socket_url(url)
    }

    /// The URL a local ticket is issued at.
    pub fn ticket_url(space_url: &str) -> String {
        super::ticket_url(space_url)
    }

    /// The URL a local ticket is exchanged at.
    pub fn pair_url(space_url: &str) -> String {
        super::pair_url(space_url)
    }

    /// The body a machine pairs with.
    pub fn pair_body(ticket: &str, name: &str, workspace: &str) -> Value {
        super::pair_body(ticket, name, workspace)
    }

    /// Checks one start-response pairing code against the Space's alphabet.
    pub fn pairing_code(value: &str) -> anyhow::Result<String> {
        super::device_code::pairing_code(value)
    }

    /// Reads the File name out of a `filename*=UTF-8''…` disposition parameter.
    pub fn disposition_name(disposition: &str) -> Option<String> {
        super::disposition_name(disposition)
    }

    /// Reads a File for upload, refusing one larger than the Space holds.
    pub fn read_page_for_upload(path: &Path) -> anyhow::Result<Vec<u8>> {
        super::read_page_for_upload(path)
    }

    pub async fn open_upload_body(path: &Path) -> anyhow::Result<(reqwest::Body, u64)> {
        super::open_upload_body(path).await
    }

    /// Polls one run for at most `timeout`, reporting each view on the way.
    pub async fn wait_for_run_within(
        credential: &Credential,
        run: Id,
        timeout: Duration,
        on_view: impl FnMut(&neha_space_api::responses::RunShowResult),
    ) -> anyhow::Result<neha_space_api::responses::RunShowResult> {
        super::wait_for_run_within(credential, run, timeout, on_view).await
    }

    /// Loads the credential saved at one path.
    pub fn load_credential_from(path: &Path) -> anyhow::Result<Credential> {
        let bytes = std::fs::read(path)?;
        if let Ok(host) = serde_json::from_slice::<crate::host::HostCredential>(&bytes) {
            let selected = host
                .space_id
                .clone()
                .context("the credential has no selected Space")?;
            return Credential::from_host(&host, &selected);
        }
        serde_json::from_slice(&bytes).context("the saved credential does not fit")
    }

    /// Writes a secret this machine user alone may read.
    pub fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        super::write_private(path, bytes)
    }
}

/// The capabilities the CLI names when it opens its command socket.
///
/// The CLI sends one command per connection and reads its answer, so it omits
/// the push opt-ins and never receives unsolicited change frames from another
/// surface.
fn hello_capabilities() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::{BotSession, hello_capabilities, write_private};

    #[tokio::test]
    async fn template_file_helpers_upload_and_download_over_the_space_routes() {
        use std::sync::{Arc, Mutex};

        use axum::Router;
        use axum::extract::{Path as AxumPath, State};
        use axum::http::{HeaderMap, StatusCode};
        use axum::routing::{get, post};

        #[derive(Clone)]
        struct Fixture {
            token: String,
            uploaded: Arc<Mutex<Option<Vec<u8>>>>,
        }

        fn expect_bearer(headers: &HeaderMap, token: &str) {
            let expected = format!("Bearer {token}");
            assert_eq!(
                headers
                    .get(reqwest::header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok()),
                Some(expected.as_str())
            );
        }

        async fn upload(
            State(fixture): State<Fixture>,
            headers: HeaderMap,
            body: axum::body::Bytes,
        ) -> axum::Json<serde_json::Value> {
            expect_bearer(&headers, &fixture.token);
            *fixture.uploaded.lock().unwrap() = Some(body.to_vec());
            axum::Json(serde_json::json!({
                "file": neha::blob::digest(&body),
                "size": body.len(),
            }))
        }

        async fn download(
            State(fixture): State<Fixture>,
            headers: HeaderMap,
            AxumPath(digest): AxumPath<String>,
        ) -> Result<Vec<u8>, (StatusCode, axum::Json<serde_json::Value>)> {
            expect_bearer(&headers, &fixture.token);
            let stored = fixture.uploaded.lock().unwrap().clone();
            match stored {
                Some(bytes) if neha::blob::digest(&bytes) == digest => Ok(bytes),
                _ => Err((
                    StatusCode::NOT_FOUND,
                    axum::Json(serde_json::json!({
                        "code": "not_found",
                        "message": "no such template file",
                    })),
                )),
            }
        }

        let fixture = Fixture {
            token: "test-token".to_owned(),
            uploaded: Arc::new(Mutex::new(None)),
        };
        let app = Router::new()
            .route("/api/bot-template/files", post(upload))
            .route("/api/bot-template/files/{digest}", get(download))
            .with_state(fixture.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = super::Credential {
            url: format!("http://{address}"),
            token: fixture.token.clone(),
            account: super::SignedIn {
                id: neha::id::Id::new(),
                display_name: "Ada".to_owned(),
                is_admin: true,
                role: None,
            },
            space_id: None,
            address: None,
        };

        let payload = b"{\"format\":\"neha-bot-template\",\"version\":1}";
        let digest = super::upload_bot_template(&credential, payload)
            .await
            .unwrap();
        assert_eq!(digest, neha::blob::digest(payload));
        assert_eq!(
            super::download_bot_template(&credential, &digest)
                .await
                .unwrap(),
            payload
        );

        let missing = "00".repeat(32);
        let error = super::download_bot_template(&credential, &missing)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("the Space refused (not_found): no such template file"),
            "{error}"
        );
        let error = super::download_bot_template(&credential, "../x")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("SHA-256"), "{error}");
        task.abort();
    }

    #[test]
    fn a_channel_patch_body_serializes_only_the_named_settings() {
        let body = super::ChannelPatchBody {
            target_bot_id: None,
            sync_mode: None,
            follow_primary: Some(true),
        };
        assert_eq!(
            serde_json::to_value(body).unwrap(),
            serde_json::json!({"follow_primary": true})
        );
        let body = super::ChannelPatchBody {
            target_bot_id: Some(neha::id::Id::new()),
            sync_mode: Some("smart"),
            follow_primary: None,
        };
        let value = serde_json::to_value(body).unwrap();
        assert!(value.get("target_bot_id").is_some());
        assert_eq!(value.get("sync_mode"), Some(&serde_json::json!("smart")));
        assert!(value.get("follow_primary").is_none());
    }

    #[test]
    fn the_cli_hello_omits_push_opt_in_capabilities() {
        let capabilities = hello_capabilities();
        assert!(capabilities.is_empty(), "{capabilities:?}");
        assert!(
            !capabilities
                .iter()
                .any(|cap| cap == neha::surface::BACKGROUND_PROCESSES_CAPABILITY)
        );
        assert!(
            !capabilities
                .iter()
                .any(|cap| cap == neha::surface::COMPUTER_CHANGES_CAPABILITY)
        );
    }

    #[test]
    fn a_bot_request_names_the_public_host_when_the_deployment_gives_one() {
        let session = BotSession {
            url: "http://space:7337".to_owned(),
            token: "bot-token".to_owned(),
            chat: None,
            host: Some("neha.example.com".to_owned()),
            bridge: None,
            client: reqwest::Client::new(),
        };
        let request = session
            .request(
                reqwest::Method::GET,
                format!(
                    "{}/api/bot/files/00000000-0000-0000-0000-000000000000",
                    session.url
                ),
            )
            .build()
            .unwrap();

        assert_eq!(
            request
                .headers()
                .get(reqwest::header::HOST)
                .and_then(|value| value.to_str().ok()),
            Some("neha.example.com")
        );
    }

    #[test]
    fn a_bot_request_keeps_the_origin_host_without_an_override() {
        let session = BotSession {
            url: "http://127.0.0.1:7337".to_owned(),
            token: "bot-token".to_owned(),
            chat: None,
            host: None,
            bridge: None,
            client: reqwest::Client::new(),
        };
        let request = session
            .request(
                reqwest::Method::GET,
                format!(
                    "{}/api/bot/files/00000000-0000-0000-0000-000000000000",
                    session.url
                ),
            )
            .build()
            .unwrap();

        assert!(request.headers().get(reqwest::header::HOST).is_none());
    }

    #[test]
    fn a_bot_request_sends_the_bridge_gate_only_to_the_bridge_origin() {
        let origin = "http://neha-peer-0123456789abcdef.localhost:54321";
        let session = BotSession {
            url: origin.to_owned(),
            token: "bot-token".to_owned(),
            chat: None,
            host: None,
            bridge: Some(neha_computer_daemon::daemon::BotBridge::new(
                origin,
                "_neha_bridge_gate=gate-secret",
            )),
            client: reqwest::Client::new(),
        };
        let request = session
            .request(
                reqwest::Method::GET,
                format!("{origin}/api/bot/files/00000000-0000-0000-0000-000000000000"),
            )
            .build()
            .unwrap();
        assert_eq!(
            request
                .headers()
                .get(reqwest::header::COOKIE)
                .and_then(|value| value.to_str().ok()),
            Some("_neha_bridge_gate=gate-secret")
        );

        // The same session never sends its capability to another host.
        let other = session
            .request(
                reqwest::Method::GET,
                "https://other.example.com/api/bot/files".to_owned(),
            )
            .build()
            .unwrap();
        assert!(other.headers().get(reqwest::header::COOKIE).is_none());
    }

    #[test]
    fn a_private_write_does_not_delete_a_file_it_did_not_create() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("credential.json");
        // An older release's predictable temporary name and a stale process
        // could leave this file here; this write did not create it.
        let foreign = directory
            .path()
            .join(format!("credential.tmp-{}", std::process::id()));
        std::fs::write(&foreign, b"another owner").unwrap();

        write_private(&target, b"new secret").unwrap();

        assert_eq!(std::fs::read(&foreign).unwrap(), b"another owner");
        assert_eq!(std::fs::read(&target).unwrap(), b"new secret");
        let leftovers: Vec<String> = std::fs::read_dir(directory.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".credential.json."))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[tokio::test]
    async fn a_pair_token_create_sends_the_session_and_parses_the_token() {
        use std::sync::{Arc, Mutex};

        use axum::extract::Json;
        use axum::http::HeaderMap;
        use axum::routing::post;
        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;

        use super::{Credential, SignedIn, create_pair_token};

        let token = URL_SAFE_NO_PAD.encode([5_u8; 32]);
        let captured = Arc::new(Mutex::new(None::<(Option<String>, serde_json::Value)>));
        let recorder = Arc::clone(&captured);
        let served_token = token.clone();
        let app = axum::Router::new().route(
            "/api/computers/pair-token",
            post(
                move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                    let recorder = Arc::clone(&recorder);
                    let served_token = served_token.clone();
                    async move {
                        let authorization = headers
                            .get("authorization")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned);
                        *recorder.lock().unwrap() = Some((authorization, body));
                        Json(serde_json::json!({
                            "token": served_token,
                            "expires_in": 600,
                        }))
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let credential = Credential {
            url: url.clone(),
            token: "session-token".to_owned(),
            account: SignedIn {
                id: neha::id::Id::new(),
                display_name: "Ada".to_owned(),
                is_admin: true,
                role: None,
            },
            space_id: None,
            address: None,
        };

        let issued = create_pair_token(&credential, Some("Lab")).await.unwrap();
        server.abort();

        assert_eq!(issued.token, token);
        assert_eq!(issued.expires_in, 600);
        let (authorization, body) = captured
            .lock()
            .unwrap()
            .clone()
            .expect("the create request was received");
        assert_eq!(authorization.as_deref(), Some("Bearer session-token"));
        assert_eq!(body, serde_json::json!({"name": "Lab"}));
    }

    #[tokio::test]
    async fn a_pair_token_redemption_maps_refusals_and_keeps_transients_retryable() {
        use std::sync::atomic::{AtomicU16, Ordering};
        use std::sync::{Arc, Mutex};

        use axum::Json;
        use axum::extract::Json as AxumJson;
        use axum::http::StatusCode;
        use axum::routing::post;
        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;

        use super::{PairTokenRefused, redeem_pair_token};

        let token = URL_SAFE_NO_PAD.encode([6_u8; 32]);
        let credential = URL_SAFE_NO_PAD.encode([7_u8; 32]);
        let computer = "01890a5d-ac96-774b-bcce-b302099a8057";
        let answer = Arc::new(AtomicU16::new(200));
        let captured = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let recorder = Arc::clone(&captured);
        let status = Arc::clone(&answer);
        let app = axum::Router::new().route(
            "/api/computer/pair-token",
            post(move |AxumJson(body): AxumJson<serde_json::Value>| {
                let recorder = Arc::clone(&recorder);
                let status = Arc::clone(&status);
                async move {
                    let code = StatusCode::from_u16(status.load(Ordering::SeqCst)).unwrap();
                    // The error body reflects the secret, as a careless
                    // Space might; the client must never show it.
                    let reflected = format!("rejected {}", body["token"]);
                    recorder.lock().unwrap().push(body);
                    let answer = serde_json::json!({
                        "message": reflected,
                        "computer": computer,
                    });
                    (code, Json(answer))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let paired = redeem_pair_token(
            &url,
            &token,
            "request-1",
            &credential,
            "Lab",
            "/workspaces/a",
        )
        .await
        .unwrap();
        assert_eq!(paired.computer, computer);
        assert_eq!(paired.credential, credential);
        let first = captured.lock().unwrap()[0].clone();
        assert_eq!(
            first,
            serde_json::json!({
                "token": token,
                "request_id": "request-1",
                "credential": credential,
                "name": "Lab",
                "workspace": "/workspaces/a",
            })
        );

        // A refused token cannot be retried: the error is the typed refusal
        // and never reflects the Space's body.
        for (code, reason) in [
            (401, "not valid or has expired"),
            (400, "not usable"),
            (403, "refused"),
        ] {
            answer.store(code, Ordering::SeqCst);
            let error = redeem_pair_token(
                &url,
                &token,
                "request-1",
                &credential,
                "Lab",
                "/workspaces/a",
            )
            .await
            .unwrap_err();
            let refusal = error
                .downcast_ref::<PairTokenRefused>()
                .unwrap_or_else(|| panic!("HTTP {code} must be a refusal: {error:#}"));
            assert_eq!(refusal.status, code);
            assert!(refusal.reason.contains(reason), "{}", refusal.reason);
            let shown = format!("{error:#}");
            assert!(shown.contains(&format!("HTTP {code}")), "{shown}");
            assert!(
                !shown.contains(&token)
                    && !shown.contains(&credential)
                    && !shown.contains(computer),
                "the refusal reflected the Space's body: {shown}"
            );
        }

        // A rate limit, a busy Space, and a server error stay retryable.
        for (code, reason) in [
            (429, "limiting pairing attempts"),
            (503, "busy"),
            (500, "failed the pairing request"),
        ] {
            answer.store(code, Ordering::SeqCst);
            let error = redeem_pair_token(
                &url,
                &token,
                "request-1",
                &credential,
                "Lab",
                "/workspaces/a",
            )
            .await
            .unwrap_err();
            assert!(
                error.downcast_ref::<PairTokenRefused>().is_none(),
                "HTTP {code} must stay retryable: {error:#}"
            );
            let shown = format!("{error:#}");
            assert!(shown.contains(reason), "{shown}");
            assert!(
                !shown.contains(&token) && !shown.contains(&credential),
                "the error reflected the Space's body: {shown}"
            );
        }
        server.abort();
    }
}
