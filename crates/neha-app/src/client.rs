//! The CLI's connection to one Space.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt as _, StreamExt as _};
use neha::file::MAX_FILE_BYTES;
use neha::id::Id;
use neha::surface::{
    ClientFrame, CommandCall, FileSummary, MODEL_PRICING_CAPABILITY, PROTOCOL_VERSION,
    STANDING_WORK_CAPABILITY, ServerFrame,
};
use neha_space::diagnostics::scrub_error;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

mod device_code;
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

/// What the CLI remembers between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Credential {
    /// The Space's base URL.
    pub url: String,
    /// The device token.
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
    /// Loads the saved credential.
    pub fn load() -> Result<Self> {
        // One resolver for the CLI and the daemon's hidden roots: a relative
        // `XDG_CONFIG_HOME` must not put the session under the working
        // directory, where a Bot can read it. A legacy copy is moved or
        // removed first; if that cleanup fails, signing in is refused.
        crate::computer::migrate_legacy_credential()?;
        saved_spaces()?;
        let path = crate::computer::credential_path()?;

        if let Some(target) = target() {
            return Self::load_space(&target);
        }
        if let Some(id) = current_space_id()? {
            let path = spaces_directory()?.join(format!("{id}.json"));
            if path.exists() {
                return Self::load_from(&path);
            }
        }
        if host_path()?.exists() {
            bail!("no Space selected; run `neha space use <address>`");
        }
        Self::load_from(&path)
    }

    /// Loads the single Space credential, ignoring a deployment target.
    pub fn load_untargeted() -> Result<Self> {
        crate::computer::migrate_legacy_credential()?;
        Self::load_from(&crate::computer::credential_path()?)
    }

    /// Loads a credential from one resolved path.
    pub(crate) fn load_from(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).with_context(|| {
            format!(
                "not signed in: {} is missing; run `neha join <invite link>`",
                path.display()
            )
        })?;
        serde_json::from_slice(&bytes).context("the saved credential is corrupt")
    }

    /// Saves the credential for later commands.
    pub fn save(&self) -> Result<()> {
        // Saving a new session also clears any old cwd-relative copy, so the
        // CLI never leaves a readable session behind.
        crate::computer::migrate_legacy_credential()?;
        // Import the previous standalone sign-in before this one replaces the
        // legacy file. A refused save must leave both copies untouched.
        self.save_space()?;
        write_private(
            &crate::computer::credential_path()?,
            &serde_json::to_vec(self)?,
        )
    }

    /// Saves this Space credential and selects it.
    pub fn save_space(&self) -> Result<()> {
        let id = self.saved_space_key()?;
        // A pre-upgrade standalone credential may exist only in the legacy
        // file. Preserve it before this sign-in becomes the selected Space.
        saved_spaces()?;
        self.write_saved_space(&id)?;
        write_private(&current_space_path()?, id.as_bytes())
    }

    /// Writes one saved entry after checking that its key still names this origin.
    fn write_saved_space(&self, id: &str) -> Result<()> {
        let directory = spaces_directory()?;
        fs::create_dir_all(&directory)
            .with_context(|| format!("cannot create {}", directory.display()))?;
        let path = directory.join(format!("{id}.json"));
        match fs::read(&path) {
            Ok(bytes) => {
                let existing = serde_json::from_slice::<Credential>(&bytes).with_context(|| {
                    format!("the saved credential at {} is corrupt", path.display())
                })?;
                if canonical_origin(&existing.url) != canonical_origin(&self.url) {
                    bail!(
                        "refusing to overwrite saved Space {} as {}; it names a different origin",
                        existing.url,
                        existing
                            .account
                            .display_name
                            .replace(['\n', '\r', '\t'], " ")
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        }
        write_private(&path, &serde_json::to_vec(self)?)
    }

    /// The stable filename key for this credential's saved Space.
    fn saved_space_key(&self) -> Result<String> {
        if let Some(id) = &self.space_id {
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                bail!("the Space identifier is not usable");
            }
            return Ok(id.clone());
        }
        space_url_key(&self.url)
    }

    /// Loads one saved Space by id, address, URL, or host.
    pub fn load_space(target: &str) -> Result<Self> {
        let directory = spaces_directory()?;
        if valid_saved_space_key(target) {
            let exact = directory.join(format!("{target}.json"));
            if exact.exists() {
                return Self::load_from(&exact);
            }
        }
        for (_key, credential) in saved_spaces()? {
            let same = credential.space_id.as_deref() == Some(target)
                || credential.address.as_deref() == Some(target)
                || canonical_origin(&credential.url) == canonical_origin(target)
                || reqwest::Url::parse(&credential.url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .is_some_and(|host| host == target);
            if same {
                return Ok(credential);
            }
        }
        bail!("no saved Space named {target}; run `neha space list`")
    }

    /// Removes this saved credential and, when it is the selected one, the pointer.
    pub fn forget(&self) -> Result<()> {
        let id = self.saved_space_key()?;
        let mut removed = std::collections::HashSet::from([id.clone()]);
        remove_saved_space_key(&id)?;
        if self.space_id.is_none() {
            // Standalone keys from the first saved-Space release have no
            // origin digest. Remove that copy too, but never a newer sign-in
            // to the same origin with a different token.
            for (key, credential) in saved_spaces()? {
                if credential.space_id.is_none()
                    && credential.token == self.token
                    && canonical_origin(&credential.url) == canonical_origin(&self.url)
                {
                    remove_saved_space_key(&key)?;
                    removed.insert(key);
                }
            }
        }
        if current_space_id()?.is_some_and(|current| removed.contains(&current)) {
            clear_selection()?;
        }
        if self.space_id.is_none() {
            self.forget_matching_legacy()?;
        }
        Ok(())
    }

    /// Removes the legacy copy only when it is this same standalone sign-in.
    fn forget_matching_legacy(&self) -> Result<()> {
        let path = crate::computer::credential_path()?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let Ok(legacy) = serde_json::from_slice::<Credential>(&bytes) else {
            return Ok(());
        };
        if legacy.space_id.is_none()
            && legacy.token == self.token
            && canonical_origin(&legacy.url) == canonical_origin(&self.url)
        {
            forget_credential()
        } else {
            Ok(())
        }
    }
}

fn state_directory() -> Result<PathBuf> {
    let path = crate::computer::credential_path()?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("the session path has no file name")?;
    Ok(path.with_file_name(format!("{name}.deployment")))
}

fn spaces_directory() -> Result<PathBuf> {
    Ok(state_directory()?.join("spaces"))
}

pub(crate) fn host_path() -> Result<PathBuf> {
    Ok(state_directory()?.join("host.json"))
}

fn current_space_path() -> Result<PathBuf> {
    Ok(state_directory()?.join("current-space"))
}

/// Returns the saved-Space key the last sign-in or `space use` selected.
pub fn current_space_id() -> Result<Option<String>> {
    let path = current_space_path()?;
    match fs::read_to_string(&path) {
        Ok(value) => {
            let value = value.trim();
            if !valid_saved_space_key(value) {
                return Ok(None);
            }
            Ok(Some(value.to_owned()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Reads every saved Space, ordered by its stable filename key.
pub(crate) fn saved_spaces() -> Result<Vec<(String, Credential)>> {
    import_legacy_space()?;
    read_saved_spaces()
}

/// Reads the saved entries without importing the legacy fallback.
fn read_saved_spaces() -> Result<Vec<(String, Credential)>> {
    let directory = spaces_directory()?;
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", directory.display()));
        }
    };
    let mut saved = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let Some(key) = path.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        let Ok(credential) = Credential::load_from(&path) else {
            continue;
        };
        saved.push((key.to_owned(), credential));
    }
    saved.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(saved)
}

/// Imports a standalone legacy credential without replacing a saved sign-in.
fn import_legacy_space() -> Result<()> {
    let path = crate::computer::credential_path()?;
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    let Ok(legacy) = serde_json::from_slice::<Credential>(&bytes) else {
        return Ok(());
    };
    if legacy.space_id.is_some() {
        return Ok(());
    }
    if read_saved_spaces()?
        .iter()
        .any(|(_, saved)| canonical_origin(&saved.url) == canonical_origin(&legacy.url))
    {
        return Ok(());
    }
    let key = legacy.saved_space_key()?;
    legacy.write_saved_space(&key)?;
    if current_space_id()?.is_none() {
        write_private(&current_space_path()?, key.as_bytes())?;
    }
    Ok(())
}

/// Returns whether a value can name one saved-Space file.
fn valid_saved_space_key(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

/// Removes one saved entry, accepting an already absent file.
fn remove_saved_space_key(key: &str) -> Result<()> {
    let path = spaces_directory()?.join(format!("{key}.json"));
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("cannot remove {}", path.display())),
    }
}

/// Turns a failed selected-Space request into advice to switch saved Spaces.
///
/// This is the CLI boundary's one enrichment point: commands, whoami, and file
/// transfers keep their original error, while an unreachable selected Space also
/// names its URL and Account and the local commands that recover it.
pub(crate) fn selected_space_failure(error: anyhow::Error) -> anyhow::Error {
    let message = format!("{error:#}");
    if !message.contains(SPACE_UNREACHABLE) {
        return error;
    }
    let Ok(credential) = Credential::load() else {
        return error;
    };
    // Only authenticated User requests carry this origin-qualified context.
    // Sign-in, pairing, and Bot requests keep the shared constant alone.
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

/// Makes a readable, origin-digested key outside the deployment-id namespace.
fn space_url_key(url: &str) -> Result<String> {
    let parsed = reqwest::Url::parse(url.trim()).context("the saved Space URL is not absolute")?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        bail!("the saved Space URL must be an absolute http(s) URL");
    }
    let origin = parsed.origin().ascii_serialization();
    let host = parsed
        .host_str()
        .context("the saved Space URL has no host")?;
    let authority = format!(
        "{host}-{}",
        parsed.port_or_known_default().unwrap_or_default()
    );
    let mut key = String::new();
    let mut separator = false;
    for character in authority.chars() {
        if character.is_ascii_alphanumeric() {
            if separator && !key.is_empty() {
                key.push('-');
            }
            separator = false;
            key.push(character.to_ascii_lowercase());
        } else {
            separator = true;
        }
    }
    if key.is_empty() {
        key.push_str("space");
    }
    let digest: String = Sha256::digest(origin.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    // Deployment Space identifiers stay raw and contain only ASCII
    // alphanumerics and hyphens, so the underscore owns this namespace.
    Ok(format!("standalone_{key}_{}", &digest[..16]))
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

/// Splits an invitation link into its Space URL and its secret.
pub fn split_invite(link: &str) -> Result<(String, String)> {
    let (base, secret) = link
        .split_once('#')
        .context("the invitation link has no secret; copy the whole link")?;
    let (scheme, rest) = base
        .split_once("://")
        .context("the invitation link must start with http://")?;
    if scheme != "http" && scheme != "https" {
        bail!("the invitation link must start with http://");
    }
    let authority = rest
        .split('/')
        .next()
        .context("the invitation link has no host")?;
    if secret.is_empty() {
        bail!("the invitation link has an empty secret");
    }

    Ok((format!("{scheme}://{authority}"), secret.to_owned()))
}

/// Joins a Space and returns its credential.
pub async fn join(link: &str, display_name: &str, password: &str) -> Result<Credential> {
    let (url, secret) = split_invite(link)?;
    let session = session(reqwest::Client::new().post(format!("{url}/api/join")).json(
        &serde_json::json!({
            "secret": secret,
            "display_name": display_name,
            "password": password,
            "kind": "cli",
            "name": crate::computer::cli_session_name(),
        }),
    ))
    .await?;

    Ok(Credential {
        url,
        token: session.0,
        account: session.1,
        space_id: None,
        address: None,
    })
}

/// Signs in to a Space and returns its credential.
/// What a password sign-in reached.
pub enum SignIn {
    /// The Space signed this client in.
    SignedIn(Credential),
    /// The account has an Authenticator: a code from it completes the
    /// sign-in through [`login_with_code`].
    CodeRequired(PendingSignIn),
}

/// A sign-in whose password checked out and whose code is still owed.
pub struct PendingSignIn {
    /// The Space.
    pub url: String,
    /// The account being signed in.
    pub display_name: String,
    /// The challenge the Space issued for the password; it lives five
    /// minutes and accepts five wrong codes.
    pub challenge: String,
}

pub async fn login(url: &str, display_name: &str, password: &str) -> Result<SignIn> {
    let url = url.trim_end_matches('/').to_owned();
    let body = json_answer(
        reqwest::Client::new()
            .post(format!("{url}/api/login"))
            .json(&serde_json::json!({
                "display_name": display_name,
                "password": password,
                "kind": "cli",
                "name": crate::computer::cli_session_name(),
            })),
    )
    .await?;
    if body["mfa_required"].as_bool() == Some(true) {
        let challenge = body["challenge"]
            .as_str()
            .context("the Space asked for a code but named no challenge")?
            .to_owned();
        return Ok(SignIn::CodeRequired(PendingSignIn {
            url,
            display_name: display_name.to_owned(),
            challenge,
        }));
    }
    let (token, account) = session_from(body)?;

    Ok(SignIn::SignedIn(Credential {
        url,
        token,
        account,
        space_id: None,
        address: None,
    }))
}

/// Completes a sign-in with the code an Authenticator shows.
pub async fn login_with_code(pending: &PendingSignIn, code: &str) -> Result<Credential> {
    let body = json_answer(
        reqwest::Client::new()
            .post(format!("{}/api/login", pending.url))
            .json(&serde_json::json!({
                "display_name": pending.display_name,
                "challenge": pending.challenge,
                "totp": code,
            })),
    )
    .await?;
    let (token, account) = session_from(body)?;

    Ok(Credential {
        url: pending.url.clone(),
        token,
        account,
        space_id: None,
        address: None,
    })
}

/// What a sign-out found at the Space.
pub enum LogoutOutcome {
    /// The Space ended the session now.
    SignedOut,
    /// The Space no longer knows the session; the client signs out anyway.
    AlreadySignedOut,
}

/// Signs this client out, or every client of the account out.
pub async fn logout(credential: &Credential, all: bool) -> Result<LogoutOutcome> {
    let response = reqwest::Client::new()
        .post(format!(
            "{}/api/logout",
            credential.url.trim_end_matches('/')
        ))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({ "all": all }))
        .send()
        .await
        .context(space_unreachable(credential))?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(LogoutOutcome::AlreadySignedOut);
    }
    accepted(response).await?;

    Ok(LogoutOutcome::SignedOut)
}

/// Clears the selected Space without forgetting any saved Space.
pub fn clear_selection() -> Result<()> {
    match fs::remove_file(current_space_path()?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("cannot clear the selected Space"),
    }
}

/// Removes whatever `load` would have selected, without needing it to parse.
pub fn forget_current() -> Result<()> {
    if let Some(id) = current_space_id()? {
        let path = spaces_directory()?.join(format!("{id}.json"));
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot remove {}", path.display()));
            }
        }
        match fs::remove_file(current_space_path()?) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("cannot clear the selected Space"),
        }
        return Ok(());
    }
    forget_credential()
}

/// Removes deployment-derived Space credentials, keeping standalone pairings.
pub fn forget_deployment_spaces() -> Result<()> {
    let current = current_space_id()?;
    let mut clear_current = false;
    for (key, credential) in saved_spaces()? {
        if credential.space_id.is_none() {
            continue;
        }
        remove_saved_space_key(&key)?;
        clear_current |= current.as_deref() == Some(key.as_str());
    }
    if clear_current {
        clear_selection()?;
    }
    Ok(())
}

/// Forgets every saved Space credential after the deployment session ends.
pub fn forget_all_spaces() -> Result<()> {
    let directory = spaces_directory()?;
    match fs::remove_dir_all(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("cannot remove {}", directory.display()));
        }
    }
    clear_selection()?;
    // Older paths still read the standalone single file after the saved set
    // is gone. A full sign-out must not leave that credential able to return.
    forget_credential()
}

/// Removes the saved credential after a sign-out.
pub fn forget_credential() -> Result<()> {
    crate::computer::migrate_legacy_credential()?;
    let path = crate::computer::credential_path()?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("cannot remove {}", path.display())),
    }
}

async fn session(request: reqwest::RequestBuilder) -> Result<(String, SignedIn)> {
    let body = json_answer(request).await?;
    session_from(body)
}

/// Sends a sign-in request and reads the JSON the Space answered.
async fn json_answer(request: reqwest::RequestBuilder) -> Result<Value> {
    let response = request.send().await.context(SPACE_UNREACHABLE)?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;

    Ok(body)
}

/// Reads the token and account of an accepted sign-in.
fn session_from(body: Value) -> Result<(String, SignedIn)> {
    let token = body["token"]
        .as_str()
        .context("the Space's answer has no token")?
        .to_owned();
    let account: SignedIn = serde_json::from_value(body["account"].clone())
        .context("the Space's account does not fit")?;

    Ok((token, account))
}

/// Returns the account the Space currently signs this credential in as.
///
/// A role can change while the CLI keeps its credential, so whoami asks the
/// Space instead of trusting the account saved at sign-in.
pub async fn me(credential: &Credential) -> Result<SignedIn> {
    let url = credential.url.trim_end_matches('/');
    let response = reqwest::Client::new()
        .get(format!("{url}/api/me"))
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

/// Returns the HTTP client for local pairing exchanges.
///
/// Both exchanges carry secrets: the one-use ticket, and the machine's new
/// credential. A redirect would hand them to whatever origin the answer names,
/// so any redirect is a refusal. This milestone pairs only with a Space on this
/// machine, so a system proxy must not see the exchange either.
fn local_pairing_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .context("cannot build the pairing HTTP client")
}

/// Asks a signed-in Space for one local pairing ticket.
///
/// The ticket is normally in the file `neha serve` wrote. This path covers a
/// Space that started without an Admin: once a User has signed in, the CLI can
/// ask the Space for the ticket itself.
/// Fetches the Admin's local diagnostics report.
pub async fn diagnostics(credential: &Credential) -> Result<Value> {
    let response = reqwest::Client::new()
        .get(format!("{}/api/diagnostics", credential.url))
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

pub async fn request_ticket(space_url: &str, token: &str) -> Result<String> {
    let response = local_pairing_client()?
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
pub async fn pair_with_ticket(space_url: &str, ticket: &str) -> Result<PairedComputer> {
    let body: Value = accepted_pairing(
        local_pairing_client()?
            .post(pair_url(space_url))
            .json(&pair_body(ticket))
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
    format!("{}/api/computer/ticket", space_url.trim_end_matches('/'))
}

/// The URL a local ticket is exchanged at.
fn pair_url(space_url: &str) -> String {
    format!("{}/api/computer/pair", space_url.trim_end_matches('/'))
}

/// The body a machine pairs with: the one-use ticket and nothing else.
fn pair_body(ticket: &str) -> Value {
    serde_json::json!({"ticket": ticket})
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

        Ok(Some(Self {
            url,
            token,
            chat,
            host,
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
        let mut request = reqwest::Client::new().request(method, url);
        if let Some(host) = &self.host {
            request = request.header(reqwest::header::HOST, host);
        }
        request
    }

    /// Uploads one File into the token's Chat.
    pub async fn upload(&self, path: &Path) -> Result<FileSummary> {
        let bytes = read_for_upload(path)?;
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .with_context(|| format!("{} has no usable file name", path.display()))?;
        let response = self
            .request(reqwest::Method::POST, format!("{}/api/bot/files", self.url))
            .query(&[
                ("name", name),
                (
                    "media_type",
                    neha::file::media_type_for(&path.to_string_lossy()),
                ),
            ])
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .bearer_auth(&self.token)
            .body(bytes)
            .send()
            .await
            .context(SPACE_UNREACHABLE)?;

        accepted(response)
            .await?
            .json()
            .await
            .context("the Space's answer does not describe a File")
    }

    /// Saves one Page version, creating the Page when `page` is absent.
    pub async fn save_page(
        &self,
        path: &Path,
        title: Option<&str>,
        page: Option<Id>,
    ) -> Result<PageSaveResult> {
        let bytes = read_for_upload(path)?;
        if bytes.len() as u64 > neha::record::MAX_PAGE_BYTES {
            bail!("a Page must be at most 2 MiB");
        }
        let command = Id::new();
        let url = page.map_or_else(
            || format!("{}/api/bot/pages", self.url),
            |page| format!("{}/api/bot/pages/{page}", self.url),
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
                format!("{}/api/bot/messages", self.url),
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

    /// Downloads one File of the token's Chat.
    pub async fn download(&self, file: Id) -> Result<(Option<String>, Vec<u8>)> {
        let response = accepted(
            self.request(
                reqwest::Method::GET,
                format!("{}/api/bot/files/{file}", self.url),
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
    let bytes = read_for_upload(path)?;
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .with_context(|| format!("{} has no usable file name", path.display()))?;
    let response = reqwest::Client::new()
        .post(format!("{}/api/chats/{chat}/files", credential.url))
        .query(&[
            ("name", name),
            (
                "media_type",
                neha::file::media_type_for(&path.to_string_lossy()),
            ),
        ])
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .bearer_auth(&credential.token)
        .body(bytes)
        .send()
        .await
        .context(space_unreachable(credential))?;
    accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space's answer does not describe a File")
}

/// Downloads one File and returns the name the Space gave it and its bytes.
///
/// The name is only a suggestion for a destination: the caller decides
/// whether it needs one, and an explicit path ignores it.
pub async fn download_file(credential: &Credential, file: Id) -> Result<(Option<String>, Vec<u8>)> {
    let response = accepted_session(
        reqwest::Client::new()
            .get(format!("{}/api/files/{file}", credential.url))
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
    let bytes = response
        .bytes()
        .await
        .context("the Space's answer was cut short")?;

    Ok((name, bytes.to_vec()))
}

/// Reads a File for upload, refusing one larger than the Space holds.
fn read_for_upload(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a file", path.display());
    }
    if metadata.len() > MAX_FILE_BYTES {
        bail!(
            "{} is {} bytes; a File can be at most {MAX_FILE_BYTES} bytes",
            path.display(),
            metadata.len()
        );
    }
    fs::read(path).with_context(|| format!("cannot read {}", path.display()))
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
    on_view: impl FnMut(&Value),
) -> Result<Value> {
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
    on_view: impl FnMut(&Value),
    on_waiting: impl FnMut(&Value) -> bool,
) -> Result<Value> {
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
    on_view: impl FnMut(&Value),
) -> Result<Value> {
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
    mut on_view: impl FnMut(&Value),
    mut on_waiting: impl FnMut(&Value) -> bool,
) -> Result<Value> {
    let mut deadline = tokio::time::Instant::now() + timeout;
    let mut socket = tokio::time::timeout(left(deadline, timeout)?, connect(credential))
        .await
        .map_err(|_| run_timeout(timeout))??;
    loop {
        let view = tokio::time::timeout(
            left(deadline, timeout)?,
            command_on(&mut socket, CommandCall::RunShow { run }),
        )
        .await
        .map_err(|_| run_timeout(timeout))??;
        on_view(&view);
        if matches!(
            view["status"].as_str(),
            Some("succeeded" | "failed" | "cancelled")
        ) {
            return Ok(view);
        }
        if view["status"].as_str() == Some("waiting") {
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
                bail!("the Space refused ({code}): {message}");
            }
            Ok(ServerFrame::ProtocolError { message, .. }) => {
                bail!("the Space could not read the command: {message}");
            }
            Ok(
                ServerFrame::Accepted { .. }
                | ServerFrame::Committed { .. }
                | ServerFrame::ComputerChanged { .. }
                | ServerFrame::Event { .. }
                | ServerFrame::Snapshot { .. }
                | ServerFrame::Hello { .. }
                | ServerFrame::Heartbeat { .. },
            ) => {}
            Err(_) => bail!("the Space sent a frame this CLI does not understand"),
        }
    }
}

/// Runs one command and returns its result.
pub async fn command(credential: &Credential, command: CommandCall) -> Result<Value> {
    let mut socket = connect(credential).await?;
    command_on(&mut socket, command).await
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
    match crate::computer::http_status(error)? {
        status if status == tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED => {
            Some(anyhow::anyhow!(SESSION_ENDED))
        }
        _ => None,
    }
}

async fn connect(credential: &Credential) -> Result<Socket> {
    let url = socket_url(&credential.url);
    let mut request = format!("{url}/api/socket")
        .into_client_request()
        .context("the Space URL is not usable")?;
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", credential.token)
            .parse()
            .context("the token is not usable")?,
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|error| {
            let error = anyhow::Error::new(error);
            session_refused(&error).unwrap_or_else(|| error.context(space_unreachable(credential)))
        })?;
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: vec![
                    STANDING_WORK_CAPABILITY.to_owned(),
                    MODEL_PRICING_CAPABILITY.to_owned(),
                ],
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
    pub fn pair_body(ticket: &str) -> Value {
        super::pair_body(ticket)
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
    pub fn read_for_upload(path: &Path) -> anyhow::Result<Vec<u8>> {
        super::read_for_upload(path)
    }

    /// Polls one run for at most `timeout`, reporting each view on the way.
    pub async fn wait_for_run_within(
        credential: &Credential,
        run: Id,
        timeout: Duration,
        on_view: impl FnMut(&Value),
    ) -> anyhow::Result<Value> {
        super::wait_for_run_within(credential, run, timeout, on_view).await
    }

    /// Loads the credential saved at one path.
    pub fn load_credential_from(path: &Path) -> anyhow::Result<Credential> {
        Credential::load_from(path)
    }

    /// Writes a secret this machine user alone may read.
    pub fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        super::write_private(path, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::{BotSession, space_url_key, write_private};

    #[test]
    fn a_saved_space_key_is_a_stable_readable_origin_slug() {
        assert_eq!(
            space_url_key("https://neha.surac.cloud").unwrap(),
            space_url_key("https://NEHA.SURAC.CLOUD:443/").unwrap()
        );
        let key = space_url_key("http://127.0.0.1:38933/").unwrap();
        assert!(key.starts_with("standalone_127-0-0-1-38933_"), "{key}");
        assert_eq!(
            space_url_key("https://neha.surac.cloud/").unwrap(),
            space_url_key("https://neha.surac.cloud").unwrap()
        );
        assert_ne!(
            space_url_key("https://a-b.example").unwrap(),
            space_url_key("https://a.b.example").unwrap()
        );
        assert_ne!(
            space_url_key("http://neha.example").unwrap(),
            space_url_key("https://neha.example").unwrap()
        );
        assert_ne!(
            space_url_key("https://neha.example:444").unwrap(),
            space_url_key("https://neha.example").unwrap()
        );
        // A raw deployment Space identifier cannot contain the underscore.
        assert!(space_url_key("https://neha.example").unwrap().contains('_'));
    }

    #[test]
    fn a_bot_request_names_the_public_host_when_the_deployment_gives_one() {
        let session = BotSession {
            url: "http://space:7337".to_owned(),
            token: "bot-token".to_owned(),
            chat: None,
            host: Some("neha.example.com".to_owned()),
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
}
