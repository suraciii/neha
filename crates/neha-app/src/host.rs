//! The deployment root: sign in once, list Spaces, and open one.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use reqwest::header::{COOKIE, ORIGIN, REFERER, SET_COOKIE};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{self, Credential, SignedIn};
use crate::computer;

/// What the CLI remembers about a deployment sign-in.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostCredential {
    /// The root origin.
    pub url: String,
    /// The deployment session token.
    pub token: String,
    /// The account that signed in.
    pub account: HostAccount,
}

/// One Account at the deployment root.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostAccount {
    /// The account identifier.
    pub id: String,
    /// The address the person signs in with.
    pub email: String,
    /// The name the account shows.
    pub display_name: String,
    /// Whether the account runs the deployment.
    pub is_operator: bool,
    /// How many Spaces the account may create.
    pub space_quota: u32,
}

/// One Space in the deployment directory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostSpace {
    /// The immutable identifier.
    pub id: String,
    /// The subdomain prefix.
    pub address: String,
    /// The name a person reads.
    pub name: String,
    /// `active`, `creating`, or another deployment state.
    pub status: String,
}

impl HostCredential {
    /// Loads the saved deployment sign-in.
    pub fn load() -> Result<Self> {
        computer::migrate_legacy_credential()?;
        let path = credential_path()?;
        let bytes = fs::read(&path).with_context(|| {
            format!(
                "not signed in to a deployment: {} is missing; run `neha login --email <email> --server <root>`",
                path.display()
            )
        })?;
        serde_json::from_slice(&bytes).context("the saved deployment credential is corrupt")
    }

    /// Saves this deployment sign-in.
    pub fn save(&self) -> Result<()> {
        computer::migrate_legacy_credential()?;
        write_private(&credential_path()?, &serde_json::to_vec(self)?)
    }

    /// Removes the saved deployment sign-in.
    pub fn forget() -> Result<()> {
        let path = credential_path()?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| format!("cannot remove {}", path.display())),
        }
    }
}

fn credential_path() -> Result<PathBuf> {
    let session = computer::credential_path()?;
    let parent = session
        .parent()
        .context("the session path has no directory")?;
    Ok(parent.join("host.json"))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("cannot restrict {}", parent.display()))?;
        }
    }
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .with_context(|| format!("cannot write {}", temporary.display()))?;
    use std::io::Write as _;
    file.write_all(bytes)
        .with_context(|| format!("cannot write {}", temporary.display()))?;
    file.sync_all()
        .with_context(|| format!("cannot flush {}", temporary.display()))?;
    fs::rename(&temporary, path)
        .with_context(|| format!("cannot move {} into place", path.display()))
}

/// Signs in to the deployment root.
pub async fn login(url: &str, email: &str, password: &str) -> Result<HostCredential> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let origin = origin(&url)?;
    let response = client()
        .post(format!("{url}/api/host/login"))
        .header(ORIGIN, &origin)
        .json(&serde_json::json!({"email": email, "password": password}))
        .send()
        .await
        .context("the deployment could not be reached")?;
    let response = accepted(response).await?;
    let cookie = response_cookie(&response, cookie_name(&url))
        .context("the deployment did not set a sign-in cookie")?;
    let account: HostAccount = response
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    Ok(HostCredential {
        url,
        token: cookie,
        account,
    })
}

/// Ends the deployment session.
pub async fn logout(credential: &HostCredential) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}/api/host/logout", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({}))
        .send()
        .await
        .context("the deployment could not be reached")?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(());
    }
    accepted(response).await?;
    Ok(())
}

/// Lists the Spaces one Account belongs to.
pub async fn spaces(credential: &HostCredential) -> Result<Vec<HostSpace>> {
    let response = client()
        .get(format!("{}/api/host/spaces", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let spaces = body["spaces"]
        .as_array()
        .context("no Spaces in the answer")?;
    spaces
        .iter()
        .cloned()
        .map(|space| serde_json::from_value(space).context("a Space does not fit"))
        .collect()
}

/// Creates one Space.
pub async fn create(
    credential: &HostCredential,
    name: &str,
    address: Option<&str>,
) -> Result<HostSpace> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}/api/host/spaces", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({
            "name": name,
            "address": address,
        }))
        .send()
        .await
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    serde_json::from_value(body["space"].clone()).context("the Space does not fit")
}

/// Renames one Space; its address stays.
pub async fn rename(credential: &HostCredential, id: &str, name: &str) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!("{}/api/host/spaces/{id}", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({"name": name}))
        .send()
        .await
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Opens one Space and returns the credential the Space accepts.
pub async fn space_credential(
    credential: &HostCredential,
    space: &HostSpace,
) -> Result<Credential> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}/api/host/spaces/{}/enter",
            credential.url, space.id
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({}))
        .send()
        .await
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let handoff = body["url"]
        .as_str()
        .context("the deployment did not answer with a handoff")?;
    let handoff_url = reqwest::Url::parse(handoff).context("the handoff is not a URL")?;
    let space_url = handoff_url.origin().ascii_serialization();
    let response = client()
        .get(handoff_url)
        .header(
            REFERER,
            format!("{}/", credential.url.trim_end_matches('/')),
        )
        .send()
        .await
        .context("the Space could not be reached")?;
    let cookie = space_cookie(&response).context("the Space did not set a session cookie")?;
    let credential = Credential {
        url: space_url,
        token: cookie,
        account: SignedIn {
            id: space
                .id
                .parse()
                .context("the Space id is not an identifier")?,
            display_name: String::new(),
            is_admin: true,
            role: Some(neha::role::Role::Owner),
        },
        space_id: Some(space.id.clone()),
        address: Some(space.address.clone()),
    };
    let account = client::me(&credential).await?;
    Ok(Credential {
        account,
        ..credential
    })
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("a deployment HTTP client")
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

fn cookie_header(url: &str, token: &str) -> String {
    format!("{}={token}", cookie_name(url))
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

fn space_cookie(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (name, value) = cookie.split_once('=')?;
            (name.starts_with("__Host-neha_space_") || name.starts_with("neha_space_"))
                .then(|| value.split(';').next().unwrap_or("").to_owned())
        })
}

async fn accepted(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let code = body["code"].as_str().unwrap_or("error");
    let message = body["message"]
        .as_str()
        .or(status.canonical_reason())
        .unwrap_or("no message");
    bail!("the deployment refused ({code}): {message}");
}
