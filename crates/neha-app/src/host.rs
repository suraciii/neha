//! The deployment root: sign in once, list Spaces, and open one.

use std::fmt;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, ORIGIN, SET_COOKIE};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use neha_host::{
    AcceptInvitationResponse, AccountBillingOverview, AdminAccountCreditDetail, AdminAccountView,
    AdminAccountsResponse, AdminCatalogResponse, AdminCreditAdjustmentResponse,
    AdminCreditsOverview, AdminModelUpdatedResponse, AdminModelsResponse,
    AdminPreviewModelsResponse, AdminProviderCreatedResponse, AdminProviderTestResponse,
    AdminProviderUpdatedResponse, AdminProvidersResponse, AdminSpaceView, AdminSpacesResponse,
    AdminUsageSummary, AdminWebSearchKeyRequest, AdminWebSearchTestResponse, AdminWebSearchUpdate,
    AdmissionSettings, AuthenticatorSetup, BillingConfigResponse, ConnectPairResponse,
    ConnectPairState, CreatedInvitation, CreatedSpaceResponse, DeploymentConfig,
    DeviceApprovalResponse, HostAccount, HostInvitation, HostMe, HostSpace, InvitationsResponse,
    MailTestResponse, SessionView, SpaceInvitationInfo, SpaceView, SpacesResponse, UrlResponse,
};
pub use neha_host_api::{
    AdminMcpOAuthClientInput, AdminMcpOAuthClientView, AdminPluginIndex, AdminPluginSettings,
    AdminPluginSettingsView, AdminSystemView, ImportedSpace, PasskeyView,
    ReceivedSpaceInvitationAccepted, ReceivedSpaceInvitationsResponse,
};
pub use neha_space::commands::plane::DepartureImpact;
use neha_space::server::{
    SpaceDirectoryInvitation, SpaceDirectoryInvitationCreated, SpaceDirectoryInvitationUrl,
    SpaceDirectoryMember,
};

use crate::direct::DirectTargetExt as _;
use neha::id::Id;
use neha_host_api::endpoints as host_api;
use neha_space_api::endpoints as space_api;

use crate::client::{self, Credential, SignedIn};

/// Returns the email or username an Account signs in with.
pub fn identifier(account: &HostAccount) -> &str {
    account
        .email
        .as_deref()
        .or(account.username.as_deref())
        .unwrap_or_default()
}

/// What the CLI remembers about a deployment sign-in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostCredential {
    /// The saved credential shape version.
    #[serde(default = "default_credential_version")]
    pub version: u32,
    /// The credential kind. Older Hosted saves decode as a Host credential.
    #[serde(default)]
    pub kind: HostCredentialKind,
    /// The root origin.
    pub url: String,
    /// The deployment session token.
    pub token: String,
    /// The account that signed in.
    pub account: HostAccount,
    /// The selected Space, when one has been opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// The stable self-hosted direct target, when this sign-in pairs over P2P.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<crate::direct::DirectTarget>,
    /// Reachable Spaces and their origins. Tokens are never duplicated here:
    /// every entry is admitted by this credential's Host Session.
    #[serde(default)]
    pub spaces: Vec<SavedSpace>,
}

/// The authoritative credential kind stored by the CLI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostCredentialKind {
    /// One Control Plane Session shared by the Deployment's Spaces.
    #[default]
    Host,
}

fn default_credential_version() -> u32 {
    1
}

/// One reachable Space saved beside its Deployment Session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedSpace {
    /// The immutable Space identifier.
    pub id: String,
    /// The immutable routing address.
    pub address: String,
    /// The readable name.
    pub name: String,
    /// The Space origin derived from the Deployment's Address mode.
    pub url: String,
    /// The Account's current role, when the directory reported it.
    #[serde(default)]
    pub role: Option<String>,
    /// The Space-local User id observed when this Space was opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_user_id: Option<String>,
}

/// Environment variable marking a Bot's Run-scoped shell.
///
/// While set, the CLI runs strictly under the Bot's Run token (like a Pod
/// ServiceAccount) and never reads, writes, or signs in to a human Account
/// session.
const BOT_TOKEN_ENV: &str = "NEHA_BOT_TOKEN";

/// Returns whether this process is running inside a Bot's Run-scoped shell.
pub fn bot_shell_active() -> bool {
    std::env::var_os(BOT_TOKEN_ENV).is_some_and(|value| !value.is_empty())
}

/// Refuses a human-Account CLI operation inside a Bot's shell.
pub fn refuse_bot_shell_account_command() -> Result<()> {
    if bot_shell_active() {
        bail!(
            "this command cannot run in a Bot's shell ({BOT_TOKEN_ENV} is active): \
             a Bot shell uses its own Run token and never reads or writes a human Account session. \
             Use the Bot's built-in tools, or ask the User or their Primary Bot."
        );
    }
    Ok(())
}

/// Refuses human Account sign-in or enrollment inside a Bot's shell.
pub fn refuse_bot_shell_sign_in() -> Result<()> {
    if bot_shell_active() {
        bail!(
            "cannot sign in to a human Account from a Bot's shell ({BOT_TOKEN_ENV} is active): \
             never ask the User to approve a CLI sign-in for a Bot shell. \
             Use the Bot's built-in tools, or ask the User or their Primary Bot."
        );
    }
    Ok(())
}

impl HostCredential {
    /// Loads the saved deployment sign-in.
    pub fn load() -> Result<Self> {
        refuse_bot_shell_account_command()?;
        let path = credential_path()?;
        Self::load_from(&path)
    }

    /// Loads the saved deployment credential at one path.
    fn load_from(path: &std::path::Path) -> Result<Self> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!(
                        "not signed in to a deployment: {} is missing; run `neha login --url <root>`",
                        path.display()
                    ),
                )
                .into());
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "cannot read the saved deployment credential at {}",
                        path.display()
                    )
                });
            }
        };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(mut credential) => {
                if credential.version == 0 {
                    credential.version = default_credential_version();
                }
                if credential.version != default_credential_version() {
                    bail!(
                        "the saved credential uses unsupported version {}; upgrade the CLI or sign in again",
                        credential.version
                    );
                }
                crate::direct::rewrite_credential_for_bridge(&mut credential);
                Ok(credential)
            }
            Err(error) => Err(error).context("the saved deployment credential is corrupt"),
        }
    }

    /// Returns the selected Space entry.
    pub fn selected_space(&self) -> Option<&SavedSpace> {
        self.space_id
            .as_deref()
            .and_then(|id| self.spaces.iter().find(|space| space.id == id))
    }

    /// Finds one saved Space by id, address, name, host, or origin.
    pub fn space(&self, target: &str) -> Option<&SavedSpace> {
        let target = target.trim();
        let trimmed_target = target.trim_end_matches('/');
        if let Some(space) = self.spaces.iter().find(|space| {
            let trimmed_url = space.url.trim_end_matches('/');
            let url_host = trimmed_url
                .strip_prefix("https://")
                .or_else(|| trimmed_url.strip_prefix("http://"))
                .unwrap_or(trimmed_url);
            space.id == target
                || space.address == target
                || trimmed_url == trimmed_target
                || url_host.eq_ignore_ascii_case(trimmed_target)
        }) {
            return Some(space);
        }
        let mut named = self.spaces.iter().filter(|space| space.name == target);
        let space = named.next()?;
        named.next().is_none().then_some(space)
    }

    /// Selects one already saved Space without another sign-in.
    pub fn select_saved_space(&mut self, target: &str) -> Result<()> {
        let space = self
            .space(target)
            .with_context(|| format!("no saved Space named {target}; run `neha space list`"))?;
        self.space_id = Some(space.id.clone());
        self.save()
    }

    /// Saves this deployment sign-in.
    pub fn save(&self) -> Result<()> {
        refuse_bot_shell_account_command()?;
        self.save_to(&credential_path()?)
    }

    /// Writes this sign-in to one explicit credential path.
    ///
    /// A direct credential is stored under its stable peer origin; the
    /// ephemeral bridge URL is a per-process runtime detail and must never be
    /// mistaken for the saved Space address.
    fn save_to(&self, path: &std::path::Path) -> Result<()> {
        if let Some(direct) = &self.direct {
            let peer = direct.peer_origin();
            let mut stored = self.clone();
            stored.url = peer.clone();
            for space in &mut stored.spaces {
                space.url = peer.clone();
            }
            return client::write_private(path, &serde_json::to_vec(&stored)?);
        }
        client::write_private(path, &serde_json::to_vec(self)?)
    }

    /// Removes the saved deployment sign-in and every derived Space entry.
    pub fn forget() -> Result<()> {
        refuse_bot_shell_account_command()?;
        let path = credential_path()?;
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot remove {}", path.display()));
            }
        }
        Ok(())
    }
}

fn credential_path() -> Result<PathBuf> {
    crate::computer::credential_path()
}

/// Reads the Deployment's capability and default-Space facts.
pub async fn config(url: &str) -> Result<DeploymentConfig> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let response = client()
        .get(format!("{url}{}", host_api::CONFIG))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Returns the origin a Space uses under this Deployment's Address mode.
pub fn space_url(config: &DeploymentConfig, address: &str) -> Result<String> {
    let root = reqwest::Url::parse(&config.root_origin)
        .context("the deployment root origin is not a URL")?;
    match config.address_mode {
        neha::deployment::AddressMode::SingleOrigin => Ok(root.origin().ascii_serialization()),
        neha::deployment::AddressMode::Subdomain => {
            let mut url = root.clone();
            url.set_host(Some(&format!("{address}.{}", config.domain)))?;
            Ok(url.origin().ascii_serialization())
        }
    }
}

/// Replaces the saved Space directory with a fresh Control Plane answer.
pub fn populate_spaces(
    credential: &mut HostCredential,
    config: &DeploymentConfig,
    spaces: &[SpaceView],
) -> Result<()> {
    let previous = credential.spaces.clone();
    credential.spaces = spaces
        .iter()
        .map(|space| {
            Ok(SavedSpace {
                id: space.space.id.to_string(),
                address: space.space.address.clone(),
                name: space.space.name.clone(),
                url: if space.url.is_empty() {
                    space_url(config, &space.space.address)?
                } else {
                    space.url.clone()
                },
                role: space.role.clone(),
                local_user_id: previous
                    .iter()
                    .find(|saved| saved.id == space.space.id.to_string())
                    .and_then(|saved| saved.local_user_id.clone()),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(selected) = credential.space_id.as_deref()
        && !credential.spaces.iter().any(|space| space.id == selected)
    {
        credential.space_id = None;
    }
    Ok(())
}

/// Replaces the saved directory when every Space already supplied its origin.
pub fn populate_known_spaces(credential: &mut HostCredential, spaces: &[SpaceView]) {
    let previous = credential.spaces.clone();
    credential.spaces = spaces
        .iter()
        .filter(|space| !space.url.is_empty())
        .map(|space| SavedSpace {
            id: space.space.id.to_string(),
            address: space.space.address.clone(),
            name: space.space.name.clone(),
            url: space.url.clone(),
            role: space.role.clone(),
            local_user_id: previous
                .iter()
                .find(|saved| saved.id == space.space.id.to_string())
                .and_then(|saved| saved.local_user_id.clone()),
        })
        .collect();
    if let Some(selected) = credential.space_id.as_deref()
        && !credential.spaces.iter().any(|space| space.id == selected)
    {
        credential.space_id = None;
    }
}

/// The part of a sign-in answer that decides whether a code is needed.
#[derive(Deserialize)]
struct LoginChallenge {
    /// Whether the Account still needs a current Authenticator code.
    #[serde(default)]
    authenticator_required: bool,
    /// Legacy alias emitted alongside or instead of `authenticator_required`
    /// across rolling upgrades. Kept as a separate field because Serde rejects
    /// a JSON object that contains both a field name and its `#[serde(alias)]`.
    #[serde(default)]
    totp_required: bool,
    /// The one-use challenge identifier.
    #[serde(default)]
    challenge: Option<String>,
}

impl LoginChallenge {
    fn requires_authenticator(&self) -> bool {
        self.authenticator_required || self.totp_required
    }
}

/// The one-value answer of an invitation lookup.
#[derive(Deserialize)]
struct InvitationQuota {
    /// The Space quota the invitation grants.
    quota: u32,
}

/// The answer that says whether an email code is required.
#[derive(Deserialize)]
struct EmailVerification {
    /// Whether a code must be verified first.
    verification_required: bool,
}

/// The answer to a request to change the deployment Account's email.
#[derive(Deserialize)]
pub struct EmailChangeAnswer {
    /// Whether the deployment sent a six-digit code to the new address.
    #[serde(default)]
    pub sent: bool,
    /// The Account, when the address changed without a code.
    #[serde(default)]
    pub account: Option<HostAccount>,
}

/// One external identity the Control Plane reports for the signed-in Account.
#[derive(Debug, Deserialize, Serialize)]
pub struct LinkedIdentity {
    /// The link's identifier.
    pub id: Id,
    /// The configured provider this identity belongs to.
    pub provider_id: String,
    /// `google`, `github`, `microsoft`, or `oidc`.
    pub kind: String,
    /// The name the provider is shown by.
    pub display_name: String,
    /// The address the provider reported when the link was last used.
    pub email: Option<String>,
    /// When the link was made.
    pub created_at: i64,
}

/// Every external identity linked to the signed-in Account.
#[derive(Debug, Deserialize, Serialize)]
pub struct LinkedIdentities {
    /// Every link, oldest first.
    pub identities: Vec<LinkedIdentity>,
}

/// An error answer whose fields a caller reads.
#[derive(Deserialize)]
struct RefusalAnswer {
    /// The stable error code, when the deployment names one.
    #[serde(default)]
    code: Option<String>,
    /// The sentence the deployment gave, when it gave one.
    #[serde(default)]
    message: Option<String>,
}

/// The Account and Space URL a Space-invitation registration answers.
#[derive(Deserialize)]
struct SpaceRegistrationAnswer {
    /// The Account the registration created or signed in.
    account: Option<HostAccount>,
    /// The Space handoff URL, when the deployment answered one.
    #[serde(default)]
    url: Option<String>,
}

/// The result of a password sign-in before an Authenticator code.
#[allow(clippy::large_enum_variant)]
pub enum LoginOutcome {
    /// The Deployment issued an ordinary Host Session.
    SignedIn(HostCredential),
    /// The password checked out; this challenge still needs a current code.
    Authenticator {
        /// The one-use, five-minute challenge identifier.
        challenge: String,
    },
}

/// Signs in to the deployment root.
pub async fn login(url: &str, identifier: &str, password: &str) -> Result<LoginOutcome> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let origin = origin(&url)?;
    let response = client()
        .post(format!("{url}{}", host_api::LOGIN))
        .header(ORIGIN, &origin)
        .json(&serde_json::json!({
            "identifier": identifier,
            "password": password,
            "client": {
                "kind": "cli",
                "name": crate::computer::cli_session_name(),
            },
        }))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let response = accepted(response).await?;
    let cookie = response_cookie(&response, cookie_name(&url));
    let body: Value = response
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let challenge: LoginChallenge = serde_json::from_value(body.clone())
        .context("the deployment returned an invalid sign-in answer")?;
    if challenge.requires_authenticator() {
        return Ok(LoginOutcome::Authenticator {
            challenge: challenge
                .challenge
                .context("the deployment asked for an Authenticator code but named no challenge")?,
        });
    }
    Ok(LoginOutcome::SignedIn(credential_from_parts(
        url.clone(),
        cookie.context("the deployment did not set a sign-in cookie")?,
        serde_json::from_value(body).context("the deployment returned an invalid Account")?,
    )))
}

/// Completes a password sign-in with a current Authenticator code.
pub async fn login_authenticator(url: &str, challenge: &str, code: &str) -> Result<HostCredential> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let origin_header = origin(&url)?;
    let payload = serde_json::json!({"challenge": challenge, "code": code});
    let mut response = client()
        .post(format!("{url}{}", host_api::LOGIN_AUTHENTICATOR))
        .header(ORIGIN, &origin_header)
        .json(&payload)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    // A pre-upgrade server only mounts the legacy `/api/host/login/totp`
    // endpoint; a 404 route miss leaves the one-use challenge unconsumed.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        response = client()
            .post(format!("{url}{}", host_api::LOGIN_TOTP))
            .header(ORIGIN, &origin_header)
            .json(&payload)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("the deployment could not be reached")?;
    }
    let response = accepted(response).await?;
    let cookie = response_cookie(&response, cookie_name(&url));
    let account: HostAccount = response
        .json()
        .await
        .context("the deployment did not return the Account")?;
    Ok(credential_from_parts(
        url.clone(),
        cookie.context("the deployment did not set a sign-in cookie")?,
        account,
    ))
}

/// Requests a one-time email login code for `email`.
pub async fn request_email_otp(url: &str, email: &str) -> Result<()> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let origin = origin(&url)?;
    let response = client()
        .post(format!("{url}{}", host_api::LOGIN_CODE_REQUEST))
        .header(ORIGIN, &origin)
        .json(&serde_json::json!({ "email": email }))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Verifies an emailed login code; may return an Authenticator challenge.
pub async fn verify_email_otp(
    url: &str,
    email: &str,
    code: &str,
    display_name: Option<&str>,
) -> Result<LoginOutcome> {
    #[derive(Serialize)]
    struct ClientMeta {
        kind: &'static str,
        name: String,
    }
    #[derive(Serialize)]
    struct VerifyEmailOtpRequest<'a> {
        email: &'a str,
        code: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        display_name: Option<&'a str>,
        client: ClientMeta,
    }

    let url = crate::computer::normalized_any_space_url(url)?;
    let origin = origin(&url)?;
    let payload = VerifyEmailOtpRequest {
        email,
        code,
        display_name,
        client: ClientMeta {
            kind: "cli",
            name: crate::computer::cli_session_name(),
        },
    };
    let response = client()
        .post(format!("{url}{}", host_api::LOGIN_CODE_VERIFY))
        .header(ORIGIN, &origin)
        .json(&payload)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let response = accepted(response).await?;
    let cookie = response_cookie(&response, cookie_name(&url));
    let body: Value = response
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let challenge: LoginChallenge = serde_json::from_value(body.clone())
        .context("the deployment returned an invalid sign-in answer")?;
    if challenge.requires_authenticator() {
        return Ok(LoginOutcome::Authenticator {
            challenge: challenge
                .challenge
                .context("the deployment asked for an Authenticator code but named no challenge")?,
        });
    }
    Ok(LoginOutcome::SignedIn(credential_from_parts(
        url.clone(),
        cookie.context("the deployment did not set a sign-in cookie")?,
        serde_json::from_value(body).context("the deployment returned an invalid Account")?,
    )))
}

/// Registers a new Account on a Deployment with open registration.
pub async fn register_open(
    url: &str,
    email: Option<&str>,
    username: Option<&str>,
    display_name: Option<&str>,
    password: &str,
    code: Option<&str>,
) -> Result<HostCredential> {
    #[derive(Serialize)]
    struct ClientMeta {
        kind: &'static str,
        name: String,
    }
    #[derive(Serialize)]
    struct RegisterOpenRequest<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        email: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        username: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        display_name: Option<&'a str>,
        password: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<&'a str>,
        client: ClientMeta,
    }

    let url = crate::computer::normalized_any_space_url(url)?;
    let origin = origin(&url)?;
    let payload = RegisterOpenRequest {
        email,
        username,
        display_name,
        password,
        code,
        client: ClientMeta {
            kind: "cli",
            name: crate::computer::cli_session_name(),
        },
    };
    let response = client()
        .post(format!("{url}{}", host_api::REGISTER))
        .header(ORIGIN, &origin)
        .json(&payload)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let response = accepted(response).await?;
    let cookie = response_cookie(&response, cookie_name(&url));
    let account: HostAccount = response
        .json()
        .await
        .context("the deployment did not return the Account")?;
    Ok(credential_from_parts(
        url.clone(),
        cookie.context("the deployment did not set a sign-in cookie")?,
        account,
    ))
}

/// Creates the first Account and default Space from a setup link.
pub async fn setup(
    url: &str,
    token: &str,
    identifier: &str,
    display_name: &str,
    password: &str,
    require_email: bool,
) -> Result<HostCredential> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let mut body = serde_json::json!({
        "token": token,
        "password": password,
        "display_name": display_name,
    });
    let field = if require_email { "email" } else { "username" };
    if let Some(object) = body.as_object_mut() {
        object.insert(field.to_owned(), serde_json::json!(identifier));
    }
    let response = client()
        .post(format!("{url}{}", host_api::SETUP))
        .header(ORIGIN, origin(&url)?)
        .json(&body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let response = accepted(response).await?;
    let cookie = response_cookie(&response, cookie_name(&url));
    let account: HostAccount = response
        .json()
        .await
        .context("the deployment did not return the Account")?;
    Ok(credential_from_parts(
        url.clone(),
        cookie.context("the deployment did not set a sign-in cookie")?,
        account,
    ))
}

fn credential_from_parts(url: String, token: String, account: HostAccount) -> HostCredential {
    HostCredential {
        version: default_credential_version(),
        kind: HostCredentialKind::Host,
        url,
        token,
        account,
        space_id: None,
        direct: None,
        spaces: Vec::new(),
    }
}

/// Requests a one-time password-reset code for a deployment Account.
pub async fn request_password_reset(url: &str, email: &str) -> Result<()> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let origin = origin(&url)?;
    let response = client()
        .post(format!("{url}{}", host_api::PASSWORD_REQUEST))
        .header(ORIGIN, &origin)
        .json(&serde_json::json!({"email": email}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Resets a deployment Account password with its one-time email code.
pub async fn reset_password(url: &str, email: &str, code: &str, password: &str) -> Result<()> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let origin = origin(&url)?;
    let response = client()
        .post(format!("{url}{}", host_api::PASSWORD_RESET))
        .header(ORIGIN, &origin)
        .json(&serde_json::json!({
            "email": email,
            "code": code,
            "password": password,
        }))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Requests a one-time code to verify the signed-in Account's email.
pub async fn request_email_verification(credential: &HostCredential) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::EMAIL_VERIFY_REQUEST
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Verifies the signed-in Account's email with a one-time code.
pub async fn verify_email(credential: &HostCredential, code: &str) -> Result<HostAccount> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}{}", credential.url, host_api::EMAIL_VERIFY))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"code": code}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not return the Account")
}

/// Ends the current deployment session, or every session of the Account.
pub async fn logout(credential: &HostCredential, all: bool) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}{}", credential.url, host_api::LOGOUT))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"all": all}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        if all {
            bail!(
                "the deployment session is no longer valid; run `neha login --url <root>` before signing out everywhere"
            );
        }
        return Ok(());
    }
    accepted(response).await?;
    Ok(())
}

/// Lists the Spaces one Account belongs to.
pub async fn spaces(credential: &HostCredential) -> Result<Vec<SpaceView>> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::SPACES))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: SpacesResponse = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.spaces)
}

/// Returns the Account and live Operator flag for the saved Host Session.
pub async fn me(credential: &HostCredential) -> Result<HostAccount> {
    me_response(credential)
        .await?
        .json()
        .await
        .context("the deployment did not return the Account")
}

/// Returns the Account and the security facts a credential change reads.
pub async fn account_security(credential: &HostCredential) -> Result<HostMe> {
    me_response(credential)
        .await?
        .json()
        .await
        .context("the deployment did not return the Account")
}

/// Reads `/api/host/me` for the saved Host Session.
async fn me_response(credential: &HostCredential) -> Result<reqwest::Response> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ME))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        bail!(client::SESSION_ENDED);
    }
    accepted(response).await
}

/// Lists the Account's live Host Sessions.
pub async fn sessions(credential: &HostCredential) -> Result<Vec<SessionView>> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::SESSIONS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Revokes one Session belonging to the signed-in Account.
pub async fn revoke_session(credential: &HostCredential, id: &str) -> Result<()> {
    let id = path_segment(id)?;
    let response = client()
        .delete(format!(
            "{}{}",
            credential.url,
            host_api::sessions_by_id(id)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Revokes every Session belonging to the signed-in Account except this one.
pub async fn revoke_other_sessions(credential: &HostCredential) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::SESSIONS_REVOKE_OTHERS
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Lists the Passkeys registered on the signed-in Account.
pub async fn passkeys(credential: &HostCredential) -> Result<Vec<PasskeyView>> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::PASSKEYS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Renames one Passkey belonging to the signed-in Account.
pub async fn rename_passkey(credential: &HostCredential, id: &str, name: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}{}",
            credential.url,
            host_api::passkeys_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({ "name": name }))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Removes one Passkey belonging to the signed-in Account.
pub async fn remove_passkey(credential: &HostCredential, id: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!(
            "{}{}",
            credential.url,
            host_api::passkeys_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Lists the external identities linked to the signed-in Account.
pub async fn identities(credential: &HostCredential) -> Result<LinkedIdentities> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::IDENTITIES))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        bail!(client::SESSION_ENDED);
    }
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Unlinks one external identity from the signed-in Account.
pub async fn unlink_identity(credential: &HostCredential, identity: &Id) -> Result<()> {
    let identity = identity.to_string();
    let identity = path_segment(&identity)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!(
            "{}{}",
            credential.url,
            host_api::identities_by_id(identity)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        bail!(client::SESSION_ENDED);
    }
    accepted(response).await?;
    Ok(())
}

/// Starts Authenticator enrollment and returns its one-time seed.
pub async fn start_authenticator(credential: &HostCredential) -> Result<AuthenticatorSetup> {
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::AUTHENTICATOR_START
        ))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Confirms a waiting Authenticator with a current code.
pub async fn confirm_authenticator(credential: &HostCredential, code: &str) -> Result<()> {
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::AUTHENTICATOR_CONFIRM
        ))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"code": code}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Removes the signed-in Account's Authenticator with a current code.
pub async fn remove_authenticator(credential: &HostCredential, code: &str) -> Result<()> {
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::AUTHENTICATOR_REMOVE
        ))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"code": code}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Resets another Account's Authenticator under Operator authority.
pub async fn reset_authenticator(credential: &HostCredential, account_id: &str) -> Result<()> {
    let account_id = path_segment(account_id)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::admin_accounts_by_id_reset_authenticator(account_id)
        ))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Changes the signed-in Account's password and keeps this Session.
pub async fn change_password(credential: &HostCredential, current: &str, new: &str) -> Result<()> {
    let response = client()
        .post(format!("{}{}", credential.url, host_api::PASSWORD_CHANGE))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"current": current, "new": new}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Asks the deployment to move this Account's email to a new address.
pub async fn request_email_change(
    credential: &HostCredential,
    body: &serde_json::Value,
) -> Result<EmailChangeAnswer> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::EMAIL_CHANGE_REQUEST
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer the email change")
}

/// Confirms the new address with the six-digit code. A `202` (the address
/// changed but ending the other Space credentials is still pending) is success.
pub async fn confirm_email_change(
    credential: &HostCredential,
    email: &str,
    code: &str,
) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::EMAIL_CHANGE_CONFIRM
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"email": email, "code": code}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Approves a terminal device code for the signed-in Account.
pub async fn approve_device(
    credential: &HostCredential,
    code: &str,
) -> Result<DeviceApprovalResponse> {
    let response = client()
        .post(format!("{}{}", credential.url, host_api::DEVICES_APPROVE))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"code": code}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Opens the QR pairing nonce a phone can scan.
pub async fn create_connect_pair(credential: &HostCredential) -> Result<ConnectPairResponse> {
    let response = client()
        .post(format!("{}{}", credential.url, host_api::CONNECT_PAIR))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Mints one self-hosted direct pairing code for this Space.
///
/// A Space that did not start with `--direct` answers unavailable; callers
/// that only add the direct option to a mixed QR ignore that answer.
pub async fn direct_pair(
    credential: &HostCredential,
    computer_pair: bool,
) -> Result<neha_host_api::routes::DirectPairResponse> {
    let response = client()
        .post(format!("{}{}", credential.url, host_api::DIRECT_PAIR))
        .bearer_auth(&credential.token)
        .json(&neha_host_api::routes::DirectPairRequest { computer_pair })
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Reports what the phone behind one pairing nonce is doing.
pub async fn connect_pair_state(
    credential: &HostCredential,
    nonce: &str,
) -> Result<ConnectPairState> {
    let nonce = path_segment(nonce)?;
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            host_api::connect_pair_by_nonce(nonce)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Reports what became of one self-hosted direct pairing code.
///
/// Only the session that minted the code may read it: the Space answers 404
/// for an unknown, foreign, or already cleaned-up code, which a watcher treats
/// as an expired code.
pub async fn direct_pair_state(
    credential: &HostCredential,
    pair_id: &str,
) -> Result<neha_host_api::routes::DirectPairState> {
    let pair_id = path_segment(pair_id)?;
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            host_api::direct_pair_by_pair_id(pair_id)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Declines a pending terminal or browser sign-in.
pub async fn deny_device(credential: &HostCredential, code: &str) -> Result<()> {
    let response = client()
        .post(format!("{}{}", credential.url, host_api::DEVICES_DENY))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"code": code}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Lists every deployment Account for an Operator.
pub async fn admin_accounts(credential: &HostCredential) -> Result<Vec<AdminAccountView>> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_ACCOUNTS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: AdminAccountsResponse = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.accounts)
}

/// Disables or restores one deployment Account.
pub async fn set_account_disabled(
    credential: &HostCredential,
    id: &str,
    disabled: bool,
) -> Result<AdminAccountView> {
    patch_admin_account(credential, id, serde_json::json!({"disabled": disabled})).await
}

/// Sets how many Spaces one deployment Account may own.
pub async fn set_account_quota(
    credential: &HostCredential,
    id: &str,
    quota: u32,
) -> Result<AdminAccountView> {
    patch_admin_account(credential, id, serde_json::json!({"space_quota": quota})).await
}

async fn patch_admin_account(
    credential: &HostCredential,
    id: &str,
    body: serde_json::Value,
) -> Result<AdminAccountView> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}{}",
            credential.url,
            host_api::admin_accounts_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not return the Account")
}

/// Lists every deployment Space for an Operator.
pub async fn admin_spaces(credential: &HostCredential) -> Result<Vec<AdminSpaceView>> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_SPACES))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: AdminSpacesResponse = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.spaces)
}

/// Disables or restores one deployment Space.
pub async fn set_space_disabled(
    credential: &HostCredential,
    id: &str,
    disabled: bool,
) -> Result<AdminSpaceView> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}{}",
            credential.url,
            host_api::admin_spaces_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"disabled": disabled}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not return the Space")
}

/// Sets or clears one Space's custom domain (Operator only).
pub async fn set_space_custom_domain(
    credential: &HostCredential,
    id: &str,
    custom_host: Option<&str>,
) -> Result<AdminSpaceView> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .put(format!(
            "{}{}",
            credential.url,
            host_api::admin_spaces_by_id_domain(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"custom_host": custom_host}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not return the Space")
}

/// Restores a deleted Space within seven days; its old credentials stay invalid.
pub async fn restore_deleted_space(credential: &HostCredential, id: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::admin_spaces_by_id_restore(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Imports one verified Space archive as a new Space owned by `owner`.
///
/// The file streams to the deployment as `application/gzip`; the archive is
/// never loaded into memory as one buffer and no archive content is logged.
pub async fn admin_import_space(
    credential: &HostCredential,
    archive: &std::path::Path,
    owner: &str,
    name: Option<&str>,
    address: Option<&str>,
) -> Result<ImportedSpace> {
    let path_metadata = tokio::fs::symlink_metadata(archive)
        .await
        .with_context(|| format!("cannot read the archive {}", archive.display()))?;
    if path_metadata.file_type().is_symlink() {
        bail!("the archive {} is a symbolic link", archive.display());
    }
    if !path_metadata.is_file() {
        bail!("the archive {} is not a regular file", archive.display());
    }
    let file = tokio::fs::File::open(archive)
        .await
        .with_context(|| format!("cannot open the archive {}", archive.display()))?;
    let metadata = file
        .metadata()
        .await
        .with_context(|| format!("cannot read the archive {}", archive.display()))?;
    if !metadata.is_file() {
        bail!("the archive {} is not a regular file", archive.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.dev() != path_metadata.dev() || metadata.ino() != path_metadata.ino() {
            bail!(
                "the archive {} changed while it was being opened",
                archive.display()
            );
        }
    }
    let length = metadata.len();
    let origin = origin(&credential.url)?;
    let mut query = vec![("owner", owner)];
    if let Some(name) = name {
        query.push(("name", name));
    }
    if let Some(address) = address {
        query.push(("address", address));
    }
    let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_SPACES_IMPORT
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .query(&query)
        .header(CONTENT_TYPE, "application/gzip")
        .header(CONTENT_LENGTH, length)
        .body(body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the archive could not be uploaded to the deployment")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not return the imported Space")
}

/// Releases a purged Space's address reservation for a new Space.
pub async fn release_sealed_address(credential: &HostCredential, address: &str) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_SPACES_RELEASE_ADDRESS
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"address": address}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Reads the Deployment registration admission policy (Operator only).
pub async fn admin_admission(credential: &HostCredential) -> Result<AdmissionSettings> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_ADMISSION))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Updates the Deployment registration admission policy (Operator only).
pub async fn admin_update_admission(
    credential: &HostCredential,
    patch: &Value,
) -> Result<AdmissionSettings> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!("{}{}", credential.url, host_api::ADMIN_ADMISSION))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(patch)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Sends one Operator mail-delivery test through the deployment's gateway.
pub async fn mail_test(credential: &HostCredential, to: &str) -> Result<MailTestResponse> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}{}", credential.url, host_api::ADMIN_MAIL_TEST))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({ "to": to }))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Lists Deployment hosted Providers and billing configuration (Operator only).
pub async fn admin_providers(credential: &HostCredential) -> Result<AdminProvidersResponse> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_PROVIDERS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Connects a new Deployment hosted Provider (Operator only).
pub async fn admin_add_provider(
    credential: &HostCredential,
    body: &Value,
) -> Result<AdminProviderCreatedResponse> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}{}", credential.url, host_api::ADMIN_PROVIDERS))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Fetches the Operator's read-only Deployment system configuration snapshot.
pub async fn admin_system(credential: &HostCredential) -> Result<AdminSystemView> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_SYSTEM))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Lists catalog vendors available for Deployment hosted Providers (Operator only).
pub async fn admin_catalog(credential: &HostCredential) -> Result<AdminCatalogResponse> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_CATALOG))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Previews the Models a Deployment Provider endpoint lists without saving it (Operator only).
pub async fn admin_preview_provider(
    credential: &HostCredential,
    body: &Value,
) -> Result<AdminPreviewModelsResponse> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_PROVIDERS_PREVIEW
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Updates one Deployment hosted Provider's label, base URL, API key, or enabled state (Operator only).
pub async fn admin_update_provider(
    credential: &HostCredential,
    id: &str,
    body: &Value,
) -> Result<AdminProviderUpdatedResponse> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}{}",
            credential.url,
            host_api::admin_providers_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Refreshes one Deployment hosted Provider's Model listing (Operator only).
pub async fn admin_refresh_provider(
    credential: &HostCredential,
    id: &str,
) -> Result<neha_host_api::AdminProviderRefreshedResponse> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::admin_providers_by_id_refresh(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Adds one Model manually to an existing Deployment Provider (Operator only).
pub async fn admin_add_model(
    credential: &HostCredential,
    provider_id: &str,
    body: &Value,
) -> Result<AdminModelUpdatedResponse> {
    let provider_id = path_segment(provider_id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::admin_providers_by_id_models(provider_id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Deletes one Deployment hosted Model (Operator only).
pub async fn admin_delete_model(credential: &HostCredential, id: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!(
            "{}{}",
            credential.url,
            host_api::admin_models_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Tests one Deployment hosted Provider's stored endpoint and sealed API key (Operator only).
pub async fn admin_test_provider(
    credential: &HostCredential,
    id: &str,
) -> Result<AdminProviderTestResponse> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::admin_providers_by_id_test(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Reads the Deployment's hosted web-search configuration (Operator only).
pub async fn admin_web_search(
    credential: &HostCredential,
) -> Result<neha::surface::WebSearchConfigView> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_WEB_SEARCH))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Replaces the Deployment's hosted web-search configuration (Operator only).
pub async fn admin_update_web_search(
    credential: &HostCredential,
    update: &AdminWebSearchUpdate,
) -> Result<neha::surface::WebSearchConfigView> {
    let origin = origin(&credential.url)?;
    let response = client()
        .put(format!("{}{}", credential.url, host_api::ADMIN_WEB_SEARCH))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(update)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Seals a Deployment web-search API key (Operator only).
pub async fn admin_set_web_search_key(
    credential: &HostCredential,
    request: &AdminWebSearchKeyRequest,
) -> Result<neha::surface::WebSearchConfigView> {
    let origin = origin(&credential.url)?;
    let response = client()
        .put(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_WEB_SEARCH_KEY
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(request)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Clears the Deployment web-search API key (Operator only).
pub async fn admin_clear_web_search_key(
    credential: &HostCredential,
) -> Result<neha::surface::WebSearchConfigView> {
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_WEB_SEARCH_KEY
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Tests the saved Deployment search backend without billing it (Operator only).
pub async fn admin_test_web_search(
    credential: &HostCredential,
) -> Result<AdminWebSearchTestResponse> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_WEB_SEARCH_TEST
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Removes one Deployment hosted Provider (Operator only).
pub async fn admin_delete_provider(credential: &HostCredential, id: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!(
            "{}{}",
            credential.url,
            host_api::admin_providers_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Lists all Deployment hosted Models (Operator only).
pub async fn admin_models(credential: &HostCredential) -> Result<AdminModelsResponse> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_MODELS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Updates pricing, publish status, or default flag of one Deployment Model (Operator only).
pub async fn admin_update_model(
    credential: &HostCredential,
    id: &str,
    patch: &Value,
) -> Result<AdminModelUpdatedResponse> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}{}",
            credential.url,
            host_api::admin_models_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(patch)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Reads global Deployment billing policy (Operator only).
pub async fn admin_billing_config(credential: &HostCredential) -> Result<BillingConfigResponse> {
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_BILLING_CONFIG
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Updates global Deployment billing policy (Operator only).
pub async fn admin_update_billing_config(
    credential: &HostCredential,
    patch: &Value,
) -> Result<BillingConfigResponse> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_BILLING_CONFIG
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(patch)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Lists all Space credit balances and exposure totals (Operator only).
pub async fn admin_credits(credential: &HostCredential) -> Result<AdminCreditsOverview> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_CREDITS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Reads the Deployment's plugin catalog settings and built-in plugins (Operator only).
pub async fn admin_plugin_settings(credential: &HostCredential) -> Result<AdminPluginSettingsView> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::ADMIN_PLUGINS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Replaces the Deployment's plugin catalog settings (Operator only).
pub async fn admin_update_plugin_settings(
    credential: &HostCredential,
    settings: &AdminPluginSettings,
) -> Result<AdminPluginSettingsView> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!("{}{}", credential.url, host_api::ADMIN_PLUGINS))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(settings)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Clears the Console plugin catalog override back to the deployment config (Operator only).
pub async fn admin_reset_plugin_settings(
    credential: &HostCredential,
) -> Result<AdminPluginSettingsView> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_PLUGINS_RESET
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Lists the Deployment's official MCP OAuth clients without their secrets (Operator only).
pub async fn admin_oauth_clients(
    credential: &HostCredential,
) -> Result<Vec<AdminMcpOAuthClientView>> {
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_OAUTH_CLIENTS
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Creates one Deployment-wide MCP OAuth client (Operator only).
pub async fn admin_add_oauth_client(
    credential: &HostCredential,
    input: &AdminMcpOAuthClientInput,
) -> Result<AdminMcpOAuthClientView> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_OAUTH_CLIENTS
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(input)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Updates one Deployment-wide MCP OAuth client (Operator only).
pub async fn admin_update_oauth_client(
    credential: &HostCredential,
    id: &str,
    input: &AdminMcpOAuthClientInput,
) -> Result<AdminMcpOAuthClientView> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}{}",
            credential.url,
            host_api::admin_oauth_clients_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(input)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Removes one Deployment-wide MCP OAuth client (Operator only).
pub async fn admin_delete_oauth_client(credential: &HostCredential, id: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!(
            "{}{}",
            credential.url,
            host_api::admin_oauth_clients_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Clears the Console MCP OAuth client override back to the deployment config (Operator only).
pub async fn admin_reset_oauth_clients(
    credential: &HostCredential,
) -> Result<Vec<AdminMcpOAuthClientView>> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::ADMIN_OAUTH_CLIENTS_RESET
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Returns the signed-in Account's self-service Deployment billing overview.
pub async fn account_billing(
    credential: &HostCredential,
    period: &str,
) -> Result<AccountBillingOverview> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::BILLING))
        .query(&[("period", period)])
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Returns one Account's credit balance and grant ledger (Operator only).
pub async fn admin_credit_detail(
    credential: &HostCredential,
    account_id: &str,
) -> Result<AdminAccountCreditDetail> {
    let account_id = path_segment(account_id)?;
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            host_api::admin_credits_by_id(account_id)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Grants Account Credits to one Account (Operator only).
pub async fn admin_grant_credit(
    credential: &HostCredential,
    account_id: &str,
    amount_milli_credits: u64,
    note: Option<&str>,
) -> Result<AdminCreditAdjustmentResponse> {
    let account_id = path_segment(account_id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::admin_credits_by_id_grant(account_id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"amount_micro_usd": amount_milli_credits, "note": note}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Revokes remaining Account Credits from one Account (Operator only).
pub async fn admin_revoke_credit(
    credential: &HostCredential,
    account_id: &str,
    amount_milli_credits: u64,
    note: Option<&str>,
) -> Result<AdminCreditAdjustmentResponse> {
    let account_id = path_segment(account_id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::admin_credits_by_id_revoke(account_id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"amount_micro_usd": amount_milli_credits, "note": note}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Suspends or resumes one Account's Deployment hosted access (Operator only).
pub async fn admin_set_credit_suspended(
    credential: &HostCredential,
    account_id: &str,
    suspended: bool,
) -> Result<AdminCreditAdjustmentResponse> {
    let account_id = path_segment(account_id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}{}",
            credential.url,
            host_api::admin_credits_by_id(account_id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"suspended": suspended}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Reads Deployment hosted usage analytics (Operator only).
pub async fn admin_usage(
    credential: &HostCredential,
    period: &str,
    space_id: Option<&str>,
    account_id: Option<&str>,
    kind: &str,
) -> Result<AdminUsageSummary> {
    let url = admin_usage_url(&credential.url, period, space_id, account_id, kind)?;
    let response = client()
        .get(url)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Names the usage family in the request, so the Deployment can filter the
/// report it answers rather than leaving the CLI to discard figures.
fn admin_usage_url(
    deployment: &str,
    period: &str,
    space_id: Option<&str>,
    account_id: Option<&str>,
    kind: &str,
) -> Result<String> {
    let mut url = reqwest::Url::parse(&format!("{deployment}{}", host_api::ADMIN_USAGE))
        .context("invalid deployment URL")?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("period", period);
        pairs.append_pair("kind", kind);
        if let Some(space_id) = space_id {
            pairs.append_pair("space_id", space_id);
        }
        if let Some(account_id) = account_id {
            pairs.append_pair("account_id", account_id);
        }
    }
    Ok(url.into())
}

/// Creates an Account invitation and returns its one-time link.
pub async fn invite(credential: &HostCredential, quota: u32) -> Result<(String, HostInvitation)> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}{}", credential.url, host_api::INVITATIONS))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"quota": quota}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: CreatedInvitation = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok((body.url, body.invitation))
}

/// Lists the deployment's Account invitations for an Operator.
pub async fn invitations(credential: &HostCredential) -> Result<Vec<HostInvitation>> {
    let response = client()
        .get(format!("{}{}", credential.url, host_api::INVITATIONS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: InvitationsResponse = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.invitations)
}

/// Revokes one unused Account invitation.
pub async fn revoke(credential: &HostCredential, id: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!(
            "{}{}",
            credential.url,
            host_api::invitations_by_id(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Applies an Account invitation to the signed-in deployment Account.
pub async fn accept(credential: &HostCredential, token: &str) -> Result<(HostAccount, bool)> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::INVITATIONS_ACCEPT
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"token": token}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let answer: AcceptInvitationResponse = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok((answer.account, answer.consumed))
}

/// Reads the quota an Account invitation grants without consuming it.
pub async fn lookup_invitation(url: &str, token: &str) -> Result<u32> {
    let response = client()
        .post(format!("{url}{}", host_api::INVITATIONS_LOOKUP))
        .json(&serde_json::json!({"token": token}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: InvitationQuota = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.quota)
}

/// Requests the email code required to redeem an Account invitation.
pub async fn verify_invitation(url: &str, token: &str, email: &str) -> Result<bool> {
    let response = client()
        .post(format!("{url}{}", host_api::INVITATIONS_VERIFY))
        .header(ORIGIN, origin(url)?)
        .json(&serde_json::json!({"token": token, "email": email}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: EmailVerification = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.verification_required)
}

/// Creates an Account from an Account invitation and signs it in.
pub async fn redeem_invitation(
    url: &str,
    token: &str,
    email: Option<&str>,
    username: Option<&str>,
    display_name: &str,
    password: &str,
    code: Option<&str>,
) -> Result<HostCredential> {
    let mut body = serde_json::json!({
        "token": token,
        "display_name": display_name,
        "password": password,
    });
    if let Some(object) = body.as_object_mut() {
        if let Some(email) = email {
            object.insert("email".to_owned(), serde_json::json!(email));
        }
        if let Some(username) = username {
            object.insert("username".to_owned(), serde_json::json!(username));
        }
        if let Some(code) = code {
            object.insert("code".to_owned(), serde_json::json!(code));
        }
    }
    let response = client()
        .post(format!("{url}{}", host_api::INVITATIONS_REDEEM))
        .header(ORIGIN, origin(url)?)
        .json(&body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let response = accepted(response).await?;
    let cookie = response_cookie(&response, cookie_name(url));
    let account: HostAccount = response
        .json()
        .await
        .context("the deployment did not return the Account")?;
    Ok(credential_from_parts(
        url.to_owned(),
        cookie.context("the deployment did not set a sign-in cookie")?,
        account,
    ))
}

/// Creates one Space, optionally assigning an Operator-configured custom domain.
pub async fn create(
    credential: &HostCredential,
    name: &str,
    address: Option<&str>,
    custom_host: Option<&str>,
) -> Result<HostSpace> {
    #[derive(Serialize)]
    struct CreateSpaceRequest<'a> {
        name: &'a str,
        address: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        custom_host: Option<&'a str>,
    }

    let origin = origin(&credential.url)?;
    let payload = CreateSpaceRequest {
        name,
        address,
        custom_host,
    };
    let response = client()
        .post(format!("{}{}", credential.url, host_api::SPACES))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&payload)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: CreatedSpaceResponse = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.space)
}

/// Renames one Space; its address stays.
pub async fn rename(credential: &HostCredential, id: &str, name: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!("{}{}", credential.url, host_api::spaces_by_id(id)))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"name": name}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Deletes one Space its Owner owns, reserving its address until release.
pub async fn delete_space(credential: &HostCredential, id: &str, name: &str) -> Result<()> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::spaces_by_id_delete(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({"name": name}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Leaves one joined Space without ending the deployment Session.
/// Reads what the signed-in Member's own Leave would dispose.
pub async fn leave_impact(credential: &HostCredential, id: &str) -> Result<DepartureImpact> {
    let id = path_segment(id)?;
    impact(credential, &host_api::spaces_by_id_leave_impact(id)).await
}

async fn impact(credential: &HostCredential, path: &str) -> Result<DepartureImpact> {
    let response = client()
        .get(format!("{}{path}", credential.url))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

pub async fn leave_space(credential: &HostCredential, id: &str) -> Result<bool> {
    let id = path_segment(id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::spaces_by_id_leave(id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let body: Value = response
            .json()
            .await
            .context("the deployment did not answer with JSON")?;
        let answer: RefusalAnswer =
            serde_json::from_value(body).context("the refusal does not fit")?;
        if answer.code.as_deref() == Some("cleanup_pending") {
            return Ok(true);
        }
        anyhow::bail!(
            "the Space could not be left: {}",
            answer
                .message
                .as_deref()
                .unwrap_or("the deployment refused the leave")
        );
    }
    accepted(response).await?;
    Ok(false)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn login_challenge_accepts_authenticator_and_legacy_totp_required() {
        let canonical: LoginChallenge = serde_json::from_value(json!({
            "authenticator_required": true,
            "challenge": "ch-new",
        }))
        .unwrap();
        assert!(canonical.requires_authenticator());
        assert_eq!(canonical.challenge.as_deref(), Some("ch-new"));

        let legacy: LoginChallenge = serde_json::from_value(json!({
            "totp_required": true,
            "challenge": "ch-old",
        }))
        .unwrap();
        assert!(legacy.requires_authenticator());
        assert_eq!(legacy.challenge.as_deref(), Some("ch-old"));

        let dual: LoginChallenge = serde_json::from_value(json!({
            "authenticator_required": true,
            "totp_required": true,
            "challenge": "ch-dual",
        }))
        .unwrap();
        assert!(dual.requires_authenticator());
        assert_eq!(dual.challenge.as_deref(), Some("ch-dual"));
    }

    #[tokio::test]
    async fn login_authenticator_falls_back_to_legacy_totp_route_on_404() {
        use axum::Router;
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        use axum::routing::post;

        let account = HostAccount {
            id: Id::new(),
            email: Some("ada@example.com".to_owned()),
            username: None,
            email_verified: true,
            display_name: "Ada".to_owned(),
            is_operator: false,
            space_quota: 1,
            status: "active".to_owned(),
            created_at: 0,
        };
        let account_for_route = account.clone();
        let app = Router::new().route(
            "/api/host/login/totp",
            post(move || {
                let account = account_for_route.clone();
                async move {
                    (
                        StatusCode::OK,
                        [(
                            axum::http::header::SET_COOKIE,
                            "neha_host=legacy-session; Path=/; HttpOnly",
                        )],
                        axum::Json(account),
                    )
                        .into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let credential = login_authenticator(&format!("http://{addr}"), "ch-1", "123456")
            .await
            .expect("404 on /api/host/login/authenticator falls back to /api/host/login/totp");
        assert_eq!(credential.token, "legacy-session");
        assert_eq!(credential.account.id, account.id);
        server.abort();
    }

    #[test]
    fn legacy_hosted_account_without_username_still_deserializes() {
        let account: HostAccount = serde_json::from_value(json!({
            "id": "01890a5d-ac96-774b-bcce-b302099a8057",
            "email": "owner@example.com",
            "email_verified": true,
            "display_name": "Owner",
            "is_operator": true,
            "space_quota": 3,
        }))
        .unwrap();
        assert_eq!(identifier(&account), "owner@example.com");
        assert_eq!(account.username, None);
    }

    #[test]
    fn an_accepted_space_url_never_carries_the_handoff_secret() {
        let accepted: ReceivedSpaceInvitationAccepted = serde_json::from_value(json!({
            "space": {
                "id": "01890a5d-ac96-774b-bcce-b302099a8057",
                "address": "studio",
                "name": "Studio",
                "owner_account_id": "01890a5d-ac96-774b-bcce-b302099a8058",
                "status": "active",
                "created_at": 1,
                "deleted_at": null,
                "role": "member",
                "url": "",
            },
            "url": "https://studio.example.com/__auth?code=secret",
        }))
        .expect("an accepted invitation");
        assert_eq!(
            accepted_space_url(&accepted).unwrap(),
            "https://studio.example.com"
        );

        let mut public = accepted.clone();
        public.space.url = "https://studio.example.com".to_owned();
        assert_eq!(
            accepted_space_url(&public).unwrap(),
            "https://studio.example.com"
        );

        let mut tainted = accepted;
        tainted.space.url = "https://studio.example.com/space?code=secret".to_owned();
        assert_eq!(
            accepted_space_url(&tainted).unwrap(),
            "https://studio.example.com"
        );
    }

    #[test]
    fn admin_usage_asks_the_deployment_for_one_usage_family() {
        assert_eq!(
            admin_usage_url("https://neha.example", "month", None, None, "compute").unwrap(),
            "https://neha.example/api/host/admin/usage?period=month&kind=compute"
        );
        assert_eq!(
            admin_usage_url(
                "https://neha.example",
                "7d",
                Some("01890a5d-ac96-774b-bcce-b302099a805d"),
                Some("01890a5d-ac96-774b-bcce-b302099a805e"),
                "all"
            )
            .unwrap(),
            "https://neha.example/api/host/admin/usage?period=7d&kind=all&space_id=01890a5d-ac96-774b-bcce-b302099a805d&account_id=01890a5d-ac96-774b-bcce-b302099a805e"
        );
        assert_eq!(
            admin_usage_url(
                "https://neha.example",
                "month&admin=1",
                Some("space#frag"),
                Some("acct+1&x=2"),
                "all"
            )
            .unwrap(),
            "https://neha.example/api/host/admin/usage?period=month%26admin%3D1&kind=all&space_id=space%23frag&account_id=acct%2B1%26x%3D2"
        );
    }

    #[test]
    fn legacy_hosted_credential_decodes_as_the_unified_shape() {
        let credential: HostCredential = serde_json::from_value(json!({
            "url": "https://neha.example",
            "token": "host-token",
            "account": {
                "id": "01890a5d-ac96-774b-bcce-b302099a8057",
                "email": "owner@example.com",
                "email_verified": true,
                "display_name": "Owner",
                "is_operator": true,
                "space_quota": 3,
            },
        }))
        .unwrap();
        assert_eq!(credential.version, 1);
        assert_eq!(credential.kind, HostCredentialKind::Host);
        assert_eq!(credential.space_id, None);
        assert!(credential.spaces.is_empty());
    }

    #[test]
    fn local_account_with_null_email_uses_its_username() {
        let account: HostAccount = serde_json::from_value(json!({
            "id": "01890a5d-ac96-774b-bcce-b302099a805b",
            "email": null,
            "username": "alice",
            "email_verified": false,
            "display_name": "Alice",
            "is_operator": false,
            "space_quota": 1,
        }))
        .unwrap();
        assert_eq!(identifier(&account), "alice");
        assert_eq!(account.email, None);
    }

    #[tokio::test]
    async fn account_wide_logout_does_not_hide_an_expired_session() {
        let app = axum::Router::new().route(
            "/api/host/logout",
            axum::routing::post(|| async {
                (
                    reqwest::StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"code": "unauthorized", "message": "expired"})),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let credential = HostCredential {
            version: 1,
            kind: HostCredentialKind::Host,
            url,
            token: "expired".to_owned(),
            account: serde_json::from_value(json!({
                "id": "01890a5d-ac96-774b-bcce-b302099a805f",
                "email": null,
                "username": "owner",
                "email_verified": false,
                "display_name": "Owner",
                "is_operator": true,
                "space_quota": 1,
            }))
            .expect("an Account"),
            space_id: None,
            direct: None,
            spaces: Vec::new(),
        };
        let error = logout(&credential, true).await.unwrap_err().to_string();
        assert!(error.contains("no longer valid"), "{error}");
        assert!(error.contains("neha login --url"), "{error}");
        assert!(logout(&credential, false).await.is_ok());
        server.abort();
    }

    #[tokio::test]
    async fn cleanup_pending_is_a_successful_leave_for_the_cli() {
        let app = axum::Router::new().route(
            "/api/host/spaces/01890a5d-ac96-774b-bcce-b302099a805c/leave",
            axum::routing::post(|| async {
                (
                    reqwest::StatusCode::SERVICE_UNAVAILABLE,
                    axum::Json(serde_json::json!({
                        "code": "cleanup_pending",
                        "message": "you have left this Space; cleanup will finish in the background",
                    })),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = HostCredential {
            version: 1,
            kind: HostCredentialKind::Host,
            url: format!("http://{address}"),
            token: "root-token".to_owned(),
            account: serde_json::from_value(json!({
                "id": "01890a5d-ac96-774b-bcce-b302099a8060",
                "email": "member@example.com",
                "email_verified": true,
                "display_name": "Member",
                "is_operator": false,
                "space_quota": 1,
            }))
            .expect("an Account"),
            space_id: None,
            direct: None,
            spaces: Vec::new(),
        };
        assert!(
            leave_space(&credential, "01890a5d-ac96-774b-bcce-b302099a805c")
                .await
                .expect("the leave")
        );
        server.abort();
    }

    #[tokio::test]
    async fn a_space_invitation_carries_its_landing_and_returns_its_link_once() {
        use std::sync::{Arc, Mutex};

        // The body the route reads; an unexpected key fails the extraction.
        #[derive(serde::Deserialize, serde::Serialize)]
        #[serde(deny_unknown_fields)]
        struct Sent {
            label: Option<String>,
            max_uses: u32,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            landing_kind: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            landing_id: Option<Id>,
        }

        let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
        let recorder = seen.clone();
        let app = axum::Router::new().route(
            "/api/space/invitations",
            axum::routing::post(move |axum::Json(sent): axum::Json<Sent>| {
                let recorder = recorder.clone();
                async move {
                    recorder
                        .lock()
                        .unwrap()
                        .push(serde_json::to_value(&sent).expect("a JSON body"));
                    // A label the test chooses names the answer it wants.
                    let (status, url) = match sent.label.as_deref() {
                        Some("Ghost") => (reqwest::StatusCode::FORBIDDEN, None),
                        Some("Replay") => (reqwest::StatusCode::OK, None),
                        _ => (
                            reqwest::StatusCode::OK,
                            Some("https://work.example.com/space-invite#one-time"),
                        ),
                    };
                    if status == reqwest::StatusCode::FORBIDDEN {
                        return (
                            status,
                            axum::Json(json!({"code": "forbidden", "message": "no such Board"})),
                        );
                    }
                    let invitation = json!({
                        "id": "01890a5d-ac96-774b-bcce-b302099a8061",
                        "created_at": 1,
                        "expires_at": 2,
                        "status": "pending",
                        "label": sent.label,
                        "max_uses": sent.max_uses,
                        "use_count": 0,
                        "kind": "link",
                        "landing_kind": sent.landing_kind,
                        "landing_id": sent.landing_id,
                        "can_manage": true,
                    });
                    (
                        status,
                        axum::Json(json!({"url": url, "invitation": invitation})),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = Credential {
            url: format!("http://{address}"),
            token: "space-token".to_owned(),
            account: SignedIn {
                id: "01890a5d-ac96-774b-bcce-b302099a8057"
                    .parse()
                    .expect("an Account"),
                display_name: "Owner".to_owned(),
                is_admin: true,
                role: Some(neha::role::Role::Owner),
            },
            space_id: Some("01890a5d-ac96-774b-bcce-b302099a805c".to_owned()),
            address: Some("work".to_owned()),
        };
        let board = "01890a5d-ac96-774b-bcce-b302099a805d"
            .parse()
            .expect("a Board");

        let (url, invitation) = create_space_invitation(
            &credential,
            Some("Ada"),
            3,
            None,
            Some(InvitationLanding {
                kind: InvitationLandingKind::Board,
                id: board,
            }),
        )
        .await
        .expect("the invitation");
        assert_eq!(
            url.as_deref(),
            Some("https://work.example.com/space-invite#one-time")
        );
        assert_eq!(invitation.label.as_deref(), Some("Ada"));
        assert_eq!(invitation.max_uses, 3);
        assert_eq!(invitation.status, "pending");
        // The answer's landing and management facts reach the CLI typed.
        assert_eq!(invitation.landing_kind.as_deref(), Some("board"));
        assert_eq!(invitation.landing_id, Some(board));
        assert!(invitation.can_manage);

        let (url, plain) = create_space_invitation(&credential, Some("Replay"), 1, None, None)
            .await
            .expect("the invitation");
        assert!(url.is_none(), "a replay returns no link");
        assert_eq!(plain.landing_kind, None, "a plain invitation lands nowhere");

        let refused = create_space_invitation(&credential, Some("Ghost"), 1, None, None)
            .await
            .expect_err("a refused invitation");
        assert_eq!(
            refused
                .downcast_ref::<HostRefusal>()
                .map(|refusal| refusal.code()),
            Some("forbidden")
        );
        assert!(
            !refused.to_string().contains("one-time"),
            "a refusal never carries a token: {refused}"
        );

        assert_eq!(
            *seen.lock().unwrap(),
            [
                json!({
                    "label": "Ada",
                    "max_uses": 3,
                    "landing_kind": "board",
                    "landing_id": "01890a5d-ac96-774b-bcce-b302099a805d",
                }),
                json!({"label": "Replay", "max_uses": 1}),
                json!({"label": "Ghost", "max_uses": 1}),
            ],
            "a landing is sent as one pair and omitted otherwise"
        );
        server.abort();
    }

    #[tokio::test]
    async fn a_space_invitation_link_is_fetched_by_id_and_refused_without_a_secret() {
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorder = calls.clone();
        let app = axum::Router::new().route(
            "/api/space/invitations/{invitation_id}/url",
            axum::routing::get(
                move |axum::extract::Path(invitation_id): axum::extract::Path<String>| {
                    let recorder = recorder.clone();
                    async move {
                        recorder.lock().unwrap().push(invitation_id.clone());
                        if invitation_id.ends_with("ff") {
                            return (
                                reqwest::StatusCode::CONFLICT,
                                axum::Json(
                                    json!({"code": "invitation_not_pending", "message": "used"}),
                                ),
                            );
                        }
                        (
                            reqwest::StatusCode::OK,
                            axum::Json(json!({
                                "url": "https://work.example.com/space-invite#one-time"
                            })),
                        )
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = Credential {
            url: format!("http://{address}"),
            token: "space-token".to_owned(),
            account: SignedIn {
                id: "01890a5d-ac96-774b-bcce-b302099a8057"
                    .parse()
                    .expect("an Account"),
                display_name: "Owner".to_owned(),
                is_admin: true,
                role: Some(neha::role::Role::Owner),
            },
            space_id: Some("01890a5d-ac96-774b-bcce-b302099a805c".to_owned()),
            address: Some("work".to_owned()),
        };
        let pending = "01890a5d-ac96-774b-bcce-b302099a8061";
        assert_eq!(
            space_invitation_url(&credential, pending)
                .await
                .expect("the link"),
            "https://work.example.com/space-invite#one-time"
        );
        let used = "01890a5d-ac96-774b-bcce-b302099a80ff";
        let error = space_invitation_url(&credential, used)
            .await
            .expect_err("a used invitation");
        let refusal = error.downcast_ref::<HostRefusal>().expect("a refusal");
        assert_eq!(refusal.code(), "invitation_not_pending");
        assert!(!error.to_string().contains("one-time"), "{error}");
        // An identifier that is not one path segment never reaches the Space.
        assert!(
            space_invitation_url(&credential, "../revoke")
                .await
                .is_err()
        );
        assert_eq!(*calls.lock().unwrap(), [pending, used]);
        server.abort();
    }

    #[tokio::test]
    async fn a_credit_adjustment_reads_the_typed_answer_and_keeps_its_body() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorder = seen.clone();
        let app = axum::Router::new().route(
            "/api/host/admin/credits/{id}/grant",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let recorder = recorder.clone();
                async move {
                    recorder.lock().unwrap().push(body);
                    axum::Json(json!({
                        "credit": {
                            "account_id": "01890a5d-ac96-774b-bcce-b302099a805c",
                            "granted_micro_usd": 10_000_000,
                            "spent_micro_usd": 3_000_000,
                            "compute_spent_micro_usd": 2_000_000,
                            "suspended": false,
                            "updated_at": 42,
                        }
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = HostCredential {
            version: 1,
            kind: HostCredentialKind::Host,
            url: format!("http://{address}"),
            token: "root-token".to_owned(),
            account: serde_json::from_value(json!({
                "id": "01890a5d-ac96-774b-bcce-b302099a8060",
                "email": "owner@example.com",
                "email_verified": true,
                "display_name": "Owner",
                "is_operator": true,
                "space_quota": 1,
            }))
            .expect("an Account"),
            space_id: None,
            direct: None,
            spaces: Vec::new(),
        };
        let answer = admin_grant_credit(
            &credential,
            "01890a5d-ac96-774b-bcce-b302099a805c",
            5_000_000,
            Some("Launch credit"),
        )
        .await
        .expect("the grant");
        assert_eq!(answer.credit.granted_micro_usd, 10_000_000);
        assert_eq!(answer.credit.spent_micro_usd, 3_000_000);
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            [json!({"amount_micro_usd": 5_000_000, "note": "Launch credit"})]
        );
        server.abort();
    }

    #[tokio::test]
    async fn plugin_and_oauth_admin_calls_send_bearer_origin_and_typed_bodies() {
        use std::sync::{Arc, Mutex};

        use axum::http::StatusCode;
        use axum::response::IntoResponse as _;

        type Call = (
            String,
            String,
            Option<String>,
            Option<String>,
            serde_json::Value,
        );
        let calls = Arc::new(Mutex::new(Vec::<Call>::new()));
        let recorder = calls.clone();
        let plugin_view = json!({
            "source": "console",
            "effective": {
                "builtin_index": true,
                "hidden_builtins": [],
                "indexes": [],
                "sources": [],
                "public_directory_kind": null,
                "public_directory_url": null,
                "allow_custom_mcp_urls": true,
            },
            "builtins": [],
        });
        let client_view = json!({
            "id": "client-1",
            "url": "https://mcp.example.com/mcp",
            "label": "Example",
            "client_id": "client-123",
            "has_secret": true,
            "auth_method": "client_secret_basic",
            "scopes": "read",
            "send_resource": true,
            "source": "console",
            "created_at": 1,
            "updated_at": 2,
        });
        let app = axum::Router::new().fallback(
            move |method: axum::http::Method,
                  uri: axum::http::Uri,
                  headers: axum::http::HeaderMap,
                  body: axum::body::Bytes| {
                let recorder = recorder.clone();
                let plugin_view = plugin_view.clone();
                let client_view = client_view.clone();
                async move {
                    let body = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
                    let header = |name: &str| {
                        headers
                            .get(name)
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned)
                    };
                    recorder.lock().unwrap().push((
                        method.to_string(),
                        uri.path().to_owned(),
                        header("origin"),
                        header("authorization"),
                        body,
                    ));
                    if method == axum::http::Method::DELETE {
                        return StatusCode::NO_CONTENT.into_response();
                    }
                    let (status, answer) = match (method.as_str(), uri.path()) {
                        ("GET", "/api/host/admin/plugins") => (StatusCode::OK, plugin_view),
                        ("PATCH", "/api/host/admin/plugins") => (StatusCode::OK, plugin_view),
                        ("POST", "/api/host/admin/plugins/reset") => (StatusCode::OK, plugin_view),
                        ("GET", "/api/host/admin/oauth-clients") => {
                            (StatusCode::OK, json!([client_view]))
                        }
                        ("POST", "/api/host/admin/oauth-clients") => (StatusCode::OK, client_view),
                        ("PATCH", "/api/host/admin/oauth-clients/client-1") => {
                            (StatusCode::OK, client_view)
                        }
                        ("POST", "/api/host/admin/oauth-clients/reset") => {
                            (StatusCode::OK, json!([client_view]))
                        }
                        _ => (
                            StatusCode::NOT_FOUND,
                            json!({"code": "not_found", "message": "unexpected route"}),
                        ),
                    };
                    (status, axum::Json(answer)).into_response()
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = HostCredential {
            version: 1,
            kind: HostCredentialKind::Host,
            url: format!("http://{address}"),
            token: "root-token".to_owned(),
            account: serde_json::from_value(json!({
                "id": "01890a5d-ac96-774b-bcce-b302099a8060",
                "email": "owner@example.com",
                "email_verified": true,
                "display_name": "Owner",
                "is_operator": true,
                "space_quota": 1,
            }))
            .expect("an Account"),
            space_id: None,
            direct: None,
            spaces: Vec::new(),
        };

        let view = admin_plugin_settings(&credential)
            .await
            .expect("plugin settings");
        assert_eq!(view.source, "console");
        let mut settings = view.effective.clone();
        settings.allow_custom_mcp_urls = false;
        let updated = admin_update_plugin_settings(&credential, &settings)
            .await
            .expect("plugin update");
        assert_eq!(updated.source, "console");
        assert_eq!(
            admin_reset_plugin_settings(&credential)
                .await
                .expect("plugin reset")
                .source,
            "console"
        );

        let clients = admin_oauth_clients(&credential)
            .await
            .expect("oauth clients");
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].id, "client-1");
        let input = AdminMcpOAuthClientInput {
            url: "https://mcp.example.com/mcp".to_owned(),
            label: Some("Example".to_owned()),
            client_id: "client-123".to_owned(),
            client_secret: Some("shh".to_owned()),
            auth_method: "client_secret_basic".to_owned(),
            scopes: Some("read".to_owned()),
            send_resource: true,
        };
        assert_eq!(
            admin_add_oauth_client(&credential, &input)
                .await
                .expect("add client")
                .id,
            "client-1"
        );
        assert!(
            admin_update_oauth_client(&credential, "client-1", &input)
                .await
                .expect("update client")
                .has_secret
        );
        admin_delete_oauth_client(&credential, "client-1")
            .await
            .expect("delete client");
        assert_eq!(
            admin_reset_oauth_clients(&credential)
                .await
                .expect("reset clients")
                .len(),
            1
        );

        let calls = calls.lock().unwrap().clone();
        assert_eq!(
            calls
                .iter()
                .map(|call| format!("{} {}", call.0, call.1))
                .collect::<Vec<_>>(),
            [
                "GET /api/host/admin/plugins",
                "PATCH /api/host/admin/plugins",
                "POST /api/host/admin/plugins/reset",
                "GET /api/host/admin/oauth-clients",
                "POST /api/host/admin/oauth-clients",
                "PATCH /api/host/admin/oauth-clients/client-1",
                "DELETE /api/host/admin/oauth-clients/client-1",
                "POST /api/host/admin/oauth-clients/reset",
            ]
        );
        let origin = format!("http://{address}");
        for call in &calls {
            assert_eq!(call.3.as_deref(), Some("Bearer root-token"));
            if call.0 == "GET" {
                assert_eq!(call.2, None, "GET {} sends no Origin", call.1);
            } else {
                assert_eq!(
                    call.2.as_deref(),
                    Some(origin.as_str()),
                    "{} {} sends Origin",
                    call.0,
                    call.1
                );
            }
        }
        assert_eq!(calls[1].4, serde_json::to_value(&settings).unwrap());
        assert_eq!(calls[4].4, serde_json::to_value(&input).unwrap());
        assert_eq!(calls[5].4, serde_json::to_value(&input).unwrap());
        assert_eq!(calls[6].4, serde_json::Value::Null);
        server.abort();
    }

    #[test]
    fn missing_deployment_credential_tells_caller_to_log_in() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("credential.json");
        let error = HostCredential::load_from(&missing).unwrap_err().to_string();
        assert!(error.contains("not signed in to a deployment"), "{error}");
        assert!(error.contains("neha login --url"), "{error}");
    }

    #[test]
    fn path_segments_refuse_route_changing_identifiers() {
        for good in [
            "client-1",
            "config:0",
            "01890a5d-ac96-774b-bcce-b302099a805c",
        ] {
            assert_eq!(path_segment(good).unwrap(), good);
        }
        for bad in [
            "",
            ".",
            "..",
            "../providers/foo",
            "a/b",
            "a\\b",
            "a?b=1",
            "a#fragment",
            "a%2fb",
            "a\tb",
            "a\nb",
            "a b",
        ] {
            assert!(path_segment(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[tokio::test]
    async fn a_route_identifier_that_is_not_one_path_segment_sends_no_request() {
        use std::sync::{Arc, Mutex};

        let calls = Arc::new(Mutex::new(0_usize));
        let recorder = calls.clone();
        let app = axum::Router::new().fallback(move || {
            let recorder = recorder.clone();
            async move {
                *recorder.lock().unwrap() += 1;
                (
                    reqwest::StatusCode::OK,
                    axum::Json(json!({"id": "client-1"})),
                )
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = HostCredential {
            version: 1,
            kind: HostCredentialKind::Host,
            url: format!("http://{address}"),
            token: "root-token".to_owned(),
            account: serde_json::from_value(json!({
                "id": "01890a5d-ac96-774b-bcce-b302099a8060",
                "email": "owner@example.com",
                "email_verified": true,
                "display_name": "Owner",
                "is_operator": true,
                "space_quota": 1,
            }))
            .expect("an Account"),
            space_id: None,
            direct: None,
            spaces: Vec::new(),
        };
        let input = AdminMcpOAuthClientInput {
            url: "https://mcp.example.com/mcp".to_owned(),
            label: None,
            client_id: "client-123".to_owned(),
            client_secret: None,
            auth_method: "none".to_owned(),
            scopes: None,
            send_resource: true,
        };
        for bad in ["../providers/foo", "a/b", ".."] {
            assert!(
                admin_update_oauth_client(&credential, bad, &input)
                    .await
                    .is_err(),
                "update with {bad:?} must fail before a request"
            );
            assert!(
                admin_delete_oauth_client(&credential, bad).await.is_err(),
                "delete with {bad:?} must fail before a request"
            );
        }
        // The remaining dynamic route identifiers share the same check.
        assert!(
            set_account_disabled(&credential, "../providers/foo", true)
                .await
                .is_err()
        );
        assert!(admin_credit_detail(&credential, "..").await.is_err());
        assert!(leave_impact(&credential, "a/b").await.is_err());
        assert_eq!(
            *calls.lock().unwrap(),
            0,
            "a refused identifier never reaches the deployment"
        );
        server.abort();
    }

    #[tokio::test]
    async fn space_import_streams_the_archive_with_origin_and_reads_the_created_space() {
        use std::sync::{Arc, Mutex};

        #[derive(Debug, Default)]
        struct Seen {
            authorization: String,
            origin: String,
            content_type: String,
            content_length: String,
            owner: String,
            name: String,
            address: String,
            body: Vec<u8>,
        }

        #[derive(serde::Deserialize)]
        struct SeenQuery {
            #[serde(default)]
            owner: Option<String>,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            address: Option<String>,
        }

        let seen = Arc::new(Mutex::new(Seen::default()));
        let recorder = seen.clone();
        let created = Id::new();
        let app = axum::Router::new().route(
            "/api/host/admin/spaces/import",
            axum::routing::post(
                move |axum::extract::Query(query): axum::extract::Query<SeenQuery>,
                      headers: axum::http::HeaderMap,
                      body: axum::body::Bytes| {
                    let recorder = recorder.clone();
                    async move {
                        let header = |name: &str| {
                            headers
                                .get(name)
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_owned()
                        };
                        let mut seen = recorder.lock().unwrap();
                        seen.authorization = header("authorization");
                        seen.origin = header("origin");
                        seen.content_type = header("content-type");
                        seen.content_length = header("content-length");
                        seen.owner = query.owner.unwrap_or_default();
                        seen.name = query.name.unwrap_or_default();
                        seen.address = query.address.unwrap_or_default();
                        seen.body = body.to_vec();
                        (
                            reqwest::StatusCode::OK,
                            axum::Json(json!({
                                "space_id": created.to_string(),
                                "address": "work",
                                "name": "Work",
                            })),
                        )
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = HostCredential {
            version: 1,
            kind: HostCredentialKind::Host,
            url: format!("http://{address}"),
            token: "operator-token".to_owned(),
            account: serde_json::from_value(json!({
                "id": "01890a5d-ac96-774b-bcce-b302099a8060",
                "email": "operator@example.com",
                "email_verified": true,
                "display_name": "Operator",
                "is_operator": true,
                "space_quota": 1,
            }))
            .expect("an Account"),
            space_id: None,
            direct: None,
            spaces: Vec::new(),
        };
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("space.tar.gz");
        let contents = b"\x1f\x8bstreamed archive bytes";
        std::fs::write(&archive, contents).unwrap();

        let imported = admin_import_space(
            &credential,
            &archive,
            "01890a5d-ac96-774b-bcce-b302099a805d",
            Some("Work"),
            Some("work"),
        )
        .await
        .expect("the import answer");
        assert_eq!(
            imported,
            ImportedSpace {
                space_id: created,
                address: "work".to_owned(),
                name: "Work".to_owned(),
            }
        );
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.authorization, "Bearer operator-token");
            assert_eq!(seen.origin, format!("http://{address}"));
            assert_eq!(seen.content_type, "application/gzip");
            assert_eq!(seen.content_length, contents.len().to_string());
            assert_eq!(seen.owner, "01890a5d-ac96-774b-bcce-b302099a805d");
            assert_eq!(seen.name, "Work");
            assert_eq!(seen.address, "work");
            assert_eq!(seen.body, contents);
        }

        // A directory is refused before any request reaches the deployment.
        let refused = admin_import_space(
            &credential,
            directory.path(),
            "01890a5d-ac96-774b-bcce-b302099a805d",
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(refused.contains("not a regular file"), "{refused}");
        #[cfg(unix)]
        {
            let link = directory.path().join("archive-link.tar.gz");
            std::os::unix::fs::symlink(&archive, &link).unwrap();
            let linked = admin_import_space(
                &credential,
                &link,
                "01890a5d-ac96-774b-bcce-b302099a805d",
                None,
                None,
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(linked.contains("symbolic link"), "{linked}");
        }
        server.abort();
    }

    #[tokio::test]
    async fn space_import_keeps_the_deployments_refusal_code_and_status() {
        let app = axum::Router::new().route(
            "/api/host/admin/spaces/import",
            axum::routing::post(|| async {
                (
                    reqwest::StatusCode::CONFLICT,
                    axum::Json(json!({"code": "address_taken", "message": "the address is taken"})),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = HostCredential {
            version: 1,
            kind: HostCredentialKind::Host,
            url: format!("http://{address}"),
            token: "operator-token".to_owned(),
            account: serde_json::from_value(json!({
                "id": "01890a5d-ac96-774b-bcce-b302099a8060",
                "email": "operator@example.com",
                "email_verified": true,
                "display_name": "Operator",
                "is_operator": true,
                "space_quota": 1,
            }))
            .expect("an Account"),
            space_id: None,
            direct: None,
            spaces: Vec::new(),
        };
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("space.tar.gz");
        std::fs::write(&archive, b"archive").unwrap();
        let error = admin_import_space(&credential, &archive, "owner", None, Some("taken"))
            .await
            .unwrap_err();
        let refusal = error.downcast_ref::<HostRefusal>().expect("a refusal");
        assert_eq!(refusal.status(), reqwest::StatusCode::CONFLICT);
        assert_eq!(refusal.code(), "address_taken");
        assert!(
            error.to_string().contains("the address is taken"),
            "{error}"
        );
        server.abort();
    }
}

/// Lists the selected Space's Members through its Settings directory.
pub async fn space_members(credential: &Credential) -> Result<Vec<SpaceDirectoryMember>> {
    let response = client()
        .get(format!("{}{}", credential.url, space_api::SPACE_MEMBERS))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(client::SPACE_UNREACHABLE)?;
    accepted_space_session(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")
}

/// Creates one Space invitation and returns its link once.
///
/// A `landing` asks the Space to grant the Account the invitation admits its
/// least role on that Board or Group once it joins. The Space refuses a
/// target that is missing from this Space or that the caller does not manage.
pub async fn create_space_invitation(
    credential: &Credential,
    label: Option<&str>,
    max_uses: u32,
    recipient: Option<&str>,
    landing: Option<InvitationLanding>,
) -> Result<(Option<String>, SpaceDirectoryInvitation)> {
    let mut body = serde_json::json!({"label": label, "max_uses": max_uses});
    if let Some(object) = body.as_object_mut() {
        if let Some(recipient) = recipient {
            object.insert("recipient".to_owned(), serde_json::json!(recipient));
        }
        if let Some(landing) = landing {
            object.insert(
                "landing_kind".to_owned(),
                serde_json::json!(landing.kind.as_str()),
            );
            object.insert("landing_id".to_owned(), serde_json::json!(landing.id));
        }
    }
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            space_api::SPACE_INVITATIONS
        ))
        .bearer_auth(&credential.token)
        .json(&body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(client::SPACE_UNREACHABLE)?;
    let body: SpaceDirectoryInvitationCreated = accepted_space_session(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    Ok((body.url, body.invitation))
}

/// Where a Space invitation lands the Account it admits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvitationLanding {
    /// Whether the target is a Board, a Group, or a Bot.
    pub kind: InvitationLandingKind,
    /// The Board, Group, or Bot in the selected Space.
    pub id: Id,
}

/// The target a Space invitation can land on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvitationLandingKind {
    /// A Board.
    Board,
    /// A Group.
    Group,
    /// A Bot.
    Bot,
}

impl InvitationLandingKind {
    /// The `landing_kind` value the Space's invitation route reads.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Group => "group",
            Self::Bot => "bot",
        }
    }
}

/// Lists the selected Space's invitation metadata.
pub async fn space_invitations(credential: &Credential) -> Result<Vec<SpaceDirectoryInvitation>> {
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            space_api::SPACE_INVITATIONS
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(client::SPACE_UNREACHABLE)?;
    accepted_space_session(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")
}

/// Returns one pending link invitation's link for its creator or a Space
/// Owner or Admin.
///
/// The Space re-derives the link from its key and the invitation id, so the
/// call carries no secret in either direction; the link is the answer alone.
pub async fn space_invitation_url(credential: &Credential, invitation_id: &str) -> Result<String> {
    let invitation_id = path_segment(invitation_id)?;
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            space_api::space_invitations_by_invitation_id_url(invitation_id)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(client::SPACE_UNREACHABLE)?;
    let body: SpaceDirectoryInvitationUrl = accepted_space_session(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    Ok(body.url)
}

/// Revokes one pending invitation in the selected Space.
pub async fn revoke_space_invitation_by_id(
    credential: &Credential,
    invitation_id: &str,
) -> Result<()> {
    let invitation_id = path_segment(invitation_id)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            space_api::space_invitations_by_invitation_id_revoke(invitation_id)
        ))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(client::SPACE_UNREACHABLE)?;
    accepted_space_session(response).await?;
    Ok(())
}

/// Previews one Member's removal in the selected Space.
pub async fn space_remove_impact(
    credential: &Credential,
    local_user_id: &str,
) -> Result<DepartureImpact> {
    let local_user_id = path_segment(local_user_id)?;
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            space_api::space_members_by_local_user_id_remove_impact(local_user_id)
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(client::SPACE_UNREACHABLE)?;
    accepted_space_session(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")
}

/// Removes one Member from the selected Space.
pub async fn space_remove_member(credential: &Credential, local_user_id: &str) -> Result<bool> {
    let local_user_id = path_segment(local_user_id)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            space_api::space_members_by_local_user_id_remove(local_user_id)
        ))
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(client::SPACE_UNREACHABLE)?;
    if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let body: Value = response
            .json()
            .await
            .context("the Space did not answer with JSON")?;
        let answer: RefusalAnswer =
            serde_json::from_value(body).context("the refusal does not fit")?;
        if answer.code.as_deref() == Some("cleanup_pending") {
            return Ok(true);
        }
        anyhow::bail!(
            "the Member could not be removed: {}",
            answer
                .message
                .as_deref()
                .unwrap_or("the Space refused the removal")
        );
    }
    accepted_space_session(response).await?;
    Ok(false)
}

/// Looks up the public facts behind a Space invitation token.
pub async fn lookup_space_invitation(
    url: &str,
    token: &str,
    credential: Option<&HostCredential>,
) -> Result<SpaceInvitationInfo> {
    let mut request = client().post(format!(
        "{}{}",
        url.trim_end_matches('/'),
        host_api::SPACE_INVITATIONS_LOOKUP
    ));
    if let Some(credential) = credential {
        request = request.bearer_auth(&credential.token);
    }
    let response = request
        .json(&serde_json::json!({"token": token}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Checks a Space invitation for a new Account and requests its email code
/// when the deployment requires one.
pub async fn verify_space_invitation(url: &str, token: &str, email: &str) -> Result<bool> {
    let origin = origin(url)?;
    let response = client()
        .post(format!("{url}{}", host_api::SPACE_INVITATIONS_VERIFY))
        .header(ORIGIN, origin)
        .json(&serde_json::json!({"token": token, "email": email}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: EmailVerification = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.verification_required)
}

/// The Account facts a Space invitation registration submits.
pub struct SpaceRegistration<'a> {
    /// The invitation's one-time secret.
    pub token: &'a str,
    /// The Hosted sign-in email, when the Deployment requires one.
    pub email: Option<&'a str>,
    /// The Local sign-in username, when the Deployment uses one.
    pub username: Option<&'a str>,
    /// The new Account's display name.
    pub display_name: &'a str,
    /// The new Account's password.
    pub password: &'a str,
    /// The emailed verification code, when required.
    pub code: Option<&'a str>,
    /// The display name in the invited Space.
    pub local_name: Option<&'a str>,
}

/// Creates and signs in a new Account from a Space invitation.
pub async fn register_space_invitation(
    url: &str,
    registration: &SpaceRegistration<'_>,
) -> Result<(HostAccount, Option<HostCredential>, bool, Option<String>)> {
    let origin = origin(url)?;
    let mut body = serde_json::json!({
        "token": registration.token,
        "display_name": registration.display_name,
        "password": registration.password,
    });
    for (field, value) in [
        ("email", registration.email),
        ("username", registration.username),
        ("code", registration.code),
        ("local_name", registration.local_name),
    ] {
        if let (Some(value), Some(object)) = (value, body.as_object_mut()) {
            object.insert(field.to_owned(), serde_json::json!(value));
        }
    }
    let response = client()
        .post(format!("{url}{}", host_api::SPACE_INVITATIONS_REGISTER))
        .header(ORIGIN, origin)
        .json(&body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let status = response.status();
    let token = response_cookie(&response, cookie_name(url)).filter(|token| !token.is_empty());
    let body: Value = response
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let answer: SpaceRegistrationAnswer =
        serde_json::from_value(body.clone()).context("the registration answer does not fit")?;
    let refusal: Option<RefusalAnswer> = serde_json::from_value(body.clone()).ok();
    let name_taken = status == reqwest::StatusCode::CONFLICT
        && refusal.as_ref().and_then(|refusal| refusal.code.as_deref()) == Some("name_taken");
    if !status.is_success() && !name_taken {
        let code = refusal
            .as_ref()
            .and_then(|refusal| refusal.code.as_deref())
            .unwrap_or("error");
        let message = refusal
            .as_ref()
            .and_then(|refusal| refusal.message.as_deref())
            .or(status.canonical_reason())
            .unwrap_or("no message");
        return Err(HostRefusal {
            status,
            code: code.to_owned(),
            message: message.to_owned(),
        }
        .into());
    }
    let account = answer
        .account
        .context("the deployment did not return the Account")?;
    let credential =
        token.map(|token| credential_from_parts(url.to_owned(), token, account.clone()));
    Ok((account, credential, name_taken, answer.url))
}

/// Accepts a Space invitation and returns the one-time Space handoff URL.
pub async fn accept_space_invitation(
    credential: &HostCredential,
    token: &str,
    local_name: Option<&str>,
) -> Result<String> {
    let origin = origin(&credential.url)?;
    let mut body = serde_json::json!({"token": token});
    if let Some(local_name) = local_name
        && let Some(object) = body.as_object_mut()
    {
        object.insert("display_name".to_owned(), serde_json::json!(local_name));
    }
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::SPACE_INVITATIONS_ACCEPT
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: UrlResponse = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(body.url)
}

/// Lists the Space invitations sent to the signed-in Account.
pub async fn received_space_invitations(
    credential: &HostCredential,
) -> Result<ReceivedSpaceInvitationsResponse> {
    let response = client()
        .get(format!(
            "{}{}",
            credential.url,
            host_api::SPACE_INVITATIONS_RECEIVED
        ))
        .bearer_auth(&credential.token)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Accepts one Space invitation sent to the signed-in Account.
pub async fn accept_received_space_invitation(
    credential: &HostCredential,
    invitation_id: &str,
    display_name: Option<&str>,
) -> Result<ReceivedSpaceInvitationAccepted> {
    let invitation_id = path_segment(invitation_id)?;
    let origin = origin(&credential.url)?;
    let body = match display_name {
        Some(display_name) => serde_json::json!({"display_name": display_name}),
        None => serde_json::json!({}),
    };
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::space_invitations_received_by_id_accept(invitation_id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")
}

/// Declines one Space invitation sent to the signed-in Account.
pub async fn decline_received_space_invitation(
    credential: &HostCredential,
    invitation_id: &str,
) -> Result<()> {
    let invitation_id = path_segment(invitation_id)?;
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::space_invitations_received_by_id_decline(invitation_id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Returns the public Space address an accepted invitation points at.
///
/// The acceptance answer also carries a one-time `/__auth` handoff URL whose
/// code would admit the holder as this Account. Only the public Space origin
/// may be printed or saved; the handoff URL never leaves this module.
pub fn accepted_space_url(accepted: &ReceivedSpaceInvitationAccepted) -> Result<String> {
    if !accepted.space.url.is_empty() {
        let url = reqwest::Url::parse(&accepted.space.url)
            .context("the accepted Space URL is not a URL")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            bail!("the accepted Space URL is not an http(s) address");
        }
        if url.query().is_none() && url.fragment().is_none() {
            return Ok(accepted.space.url.clone());
        }
        return Ok(url.origin().ascii_serialization());
    }
    let handoff = reqwest::Url::parse(&accepted.url).context("the Space handoff is not a URL")?;
    if !matches!(handoff.scheme(), "http" | "https") || handoff.host_str().is_none() {
        bail!("the accepted Space URL is not an http(s) address");
    }
    Ok(handoff.origin().ascii_serialization())
}

/// Saves one accepted Space into the deployment credential and selects it.
pub fn remember_accepted_space(
    credential: &mut HostCredential,
    accepted: &ReceivedSpaceInvitationAccepted,
) -> Result<()> {
    let space = &accepted.space;
    let url = accepted_space_url(accepted)?;
    let id = space.space.id.to_string();
    let previous = credential
        .spaces
        .iter()
        .find(|saved| saved.id == id)
        .and_then(|saved| saved.local_user_id.clone());
    credential.spaces.retain(|saved| saved.id != id);
    credential.spaces.push(SavedSpace {
        id: id.clone(),
        address: space.space.address.clone(),
        name: space.space.name.clone(),
        url,
        role: space.role.clone(),
        local_user_id: previous,
    });
    credential.space_id = Some(id);
    credential.save()
}

/// Opens one Space and returns the credential the Space accepts.
pub async fn space_credential(
    credential: &HostCredential,
    space_id: Id,
    address: &str,
) -> Result<Credential> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}{}",
            credential.url,
            host_api::spaces_by_id_enter(space_id)
        ))
        .header(ORIGIN, origin)
        .bearer_auth(&credential.token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: UrlResponse = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let handoff_url = reqwest::Url::parse(&body.url).context("the handoff is not a URL")?;
    // Validate the origin before using it. Native clients keep the Host Session
    // token; the browser's one-use /__auth exchange is not a CLI auth path.
    let mut space_url =
        crate::computer::normalized_any_space_url(&handoff_url.origin().ascii_serialization())?;
    // The handoff returns the deployment's own browser origin, which on a
    // direct peer names the Space's loopback address, not the client's. Keep
    // every Space request on the local bridge that actually reaches it.
    if credential.direct.is_some()
        && let Some(info) = crate::direct::installed_bridge()
    {
        space_url = info.url;
    }
    space_from_handoff(credential, space_id, address, &space_url).await
}

/// Opens a Space at an origin the Control Plane already admitted.
pub async fn space_from_handoff(
    credential: &HostCredential,
    space_id: Id,
    address: &str,
    space_url: &str,
) -> Result<Credential> {
    let credential = Credential {
        url: space_url.to_owned(),
        token: credential.token.clone(),
        account: SignedIn {
            id: space_id,
            display_name: String::new(),
            is_admin: true,
            role: Some(neha::role::Role::Owner),
        },
        space_id: Some(space_id.to_string()),
        address: Some(address.to_owned()),
    };
    let account = client::me(&credential).await?;
    Ok(Credential {
        account,
        ..credential
    })
}

/// HTTP client for Control Plane requests.
///
/// Every request refuses redirects and pins `*.localhost` targets directly to
/// loopback so local SingleOrigin commands never depend on OS DNS.
struct HostClient;

impl HostClient {
    fn build(url: &str) -> reqwest::Client {
        crate::direct::with_gate_cookie(crate::client::no_redirect_http_builder(url), url)
            .build()
            .expect("a deployment HTTP client")
    }

    fn get(self, url: impl AsRef<str>) -> reqwest::RequestBuilder {
        let url = url.as_ref();
        Self::build(url).get(url)
    }

    fn post(self, url: impl AsRef<str>) -> reqwest::RequestBuilder {
        let url = url.as_ref();
        Self::build(url).post(url)
    }

    fn patch(self, url: impl AsRef<str>) -> reqwest::RequestBuilder {
        let url = url.as_ref();
        Self::build(url).patch(url)
    }

    fn put(self, url: impl AsRef<str>) -> reqwest::RequestBuilder {
        let url = url.as_ref();
        Self::build(url).put(url)
    }

    fn delete(self, url: impl AsRef<str>) -> reqwest::RequestBuilder {
        let url = url.as_ref();
        Self::build(url).delete(url)
    }
}

fn client() -> HostClient {
    HostClient
}

/// Returns one caller-supplied identifier when it is exactly one URL path
/// segment.
///
/// An identifier is interpolated into a route path, so a value holding a
/// separator, a parent component, a query, a fragment, an escape, whitespace,
/// or a control character could reach a different route than the caller named.
/// Every such value is refused before a request is built.
fn path_segment(segment: &str) -> Result<&str> {
    if segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.contains(['/', '\\', '?', '#', '%'])
        || segment
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        bail!("the identifier {segment:?} is not one URL path segment");
    }
    Ok(segment)
}

fn origin(url: &str) -> Result<String> {
    let url = reqwest::Url::parse(url).context("the deployment URL is not a URL")?;
    Ok(url.origin().ascii_serialization())
}

fn cookie_name(url: &str) -> &'static str {
    if url.starts_with("https://") {
        "__Host-neha_host"
    } else {
        "neha_host"
    }
}

fn response_cookie(response: &reqwest::Response, name: &str) -> Option<String> {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (cookie_name, value) = cookie.split_once('=')?;
            (cookie_name == name).then(|| value.split(';').next().unwrap_or("").to_owned())
        })
}

/// A deployment's non-success response, kept typed so a caller can handle a
/// specific protocol failure without parsing an error's display text.
#[derive(Debug)]
pub(crate) struct HostRefusal {
    status: reqwest::StatusCode,
    code: String,
    message: String,
}

impl HostRefusal {
    /// One refusal for a classification test.
    #[cfg(test)]
    pub(crate) fn for_test(status: reqwest::StatusCode) -> Self {
        Self::for_test_code(status, "", "")
    }

    /// One refusal with an explicit status, code, and message for unit tests.
    #[cfg(test)]
    pub(crate) fn for_test_code(status: reqwest::StatusCode, code: &str, message: &str) -> Self {
        Self {
            status,
            code: code.to_owned(),
            message: message.to_owned(),
        }
    }

    /// The HTTP status the deployment answered with.
    pub(crate) fn status(&self) -> reqwest::StatusCode {
        self.status
    }

    /// The stable wire error code, when the deployment named one.
    pub(crate) fn code(&self) -> &str {
        &self.code
    }

    /// Whether the deployment rejected the saved Session itself.
    pub(crate) fn is_unauthorized(&self) -> bool {
        self.status == reqwest::StatusCode::UNAUTHORIZED
    }

    /// Whether an Account already uses the requested email.
    pub(crate) fn is_account_exists(&self) -> bool {
        self.status == reqwest::StatusCode::CONFLICT && self.code == "account_exists"
    }

    /// Whether a Local Account already uses the requested username.
    pub(crate) fn is_username_taken(&self) -> bool {
        self.status == reqwest::StatusCode::FORBIDDEN
            && self.message.contains("username is already registered")
    }

    /// Whether removing this identity would leave the Account no way to sign in.
    pub(crate) fn is_last_sign_in_method(&self) -> bool {
        self.status == reqwest::StatusCode::BAD_REQUEST && self.code == "last_sign_in_method"
    }

    /// Whether the deployment knows no such identity for this Account.
    pub(crate) fn is_identity_missing(&self) -> bool {
        self.status == reqwest::StatusCode::NOT_FOUND && self.code == "not_found"
    }
}

impl fmt::Display for HostRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the deployment refused ({}): {}",
            self.code, self.message
        )
    }
}

impl std::error::Error for HostRefusal {}

async fn accepted(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let answer: Option<RefusalAnswer> = serde_json::from_value(body).ok();
    let code = answer
        .as_ref()
        .and_then(|answer| answer.code.as_deref())
        .unwrap_or("error");
    let message = answer
        .as_ref()
        .and_then(|answer| answer.message.as_deref())
        .or(status.canonical_reason())
        .unwrap_or("no message");
    Err(HostRefusal {
        status,
        code: code.to_owned(),
        message: message.to_owned(),
    }
    .into())
}

/// Maps an expired Space Session to the same recovery as a command socket.
async fn accepted_space_session(response: reqwest::Response) -> Result<reqwest::Response> {
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        bail!(client::SESSION_ENDED);
    }
    accepted(response).await
}
