//! The deployment root: sign in once, list Spaces, and open one.

use std::fmt;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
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
    /// The email the person signs in with, when the deployment requires one.
    pub email: Option<String>,
    /// The Local username the person signs in with.
    #[serde(default)]
    pub username: Option<String>,
    /// Whether the Account has verified control of its email address.
    #[serde(default)]
    pub email_verified: bool,
    /// The name the account shows.
    pub display_name: String,
    /// Whether the account runs the deployment.
    pub is_operator: bool,
    /// How many Spaces the account may create.
    pub space_quota: u32,
}

impl HostAccount {
    /// Returns the email or username this Account signs in with.
    pub fn identifier(&self) -> &str {
        self.email
            .as_deref()
            .or(self.username.as_deref())
            .unwrap_or_default()
    }
}

/// One Account in the Operator's deployment directory.
#[derive(Clone, Debug, Deserialize)]
pub struct HostAdminAccount {
    /// The immutable identifier.
    pub id: String,
    /// The email the person signs in with, when present.
    pub email: Option<String>,
    /// The Local username the person signs in with.
    #[serde(default)]
    pub username: Option<String>,
    /// The name the account shows.
    pub display_name: String,
    /// Whether the account runs the deployment.
    pub is_operator: bool,
    /// How many Spaces the account may create.
    pub space_quota: u32,
    /// `active` or `disabled`.
    pub status: String,
}

impl HostAdminAccount {
    /// Returns the email or username this Account signs in with.
    pub fn identifier(&self) -> &str {
        self.email
            .as_deref()
            .or(self.username.as_deref())
            .unwrap_or_default()
    }
}

/// One Account invitation, without its one-time bearer token.
#[derive(Clone, Debug, Deserialize)]
pub struct HostInvitation {
    /// The immutable identifier.
    pub id: String,
    /// How many Spaces accepting it grants.
    pub quota: u32,
    /// When it was created, in microseconds since the Unix epoch.
    pub created_at: i64,
    /// When it stops being valid, in microseconds since the Unix epoch.
    pub expires_at: i64,
    /// When an Account consumed it.
    pub used_at: Option<i64>,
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
    /// The Account that owns it; older deployments omit this field.
    #[serde(default)]
    pub owner_account_id: String,
    /// `active`, `creating`, or another deployment state.
    pub status: String,
    /// The signed-in Account's role, when this deployment reports it.
    #[serde(default)]
    pub role: Option<String>,
}

/// One active Member of a Space, as its Owner may read them.
#[derive(Clone, Debug, Deserialize)]
pub struct HostSpaceMember {
    /// The Member's deployment Account.
    pub account_id: String,
    /// The email the Member signs in with, when present.
    pub email: Option<String>,
    /// The Local username the Member signs in with.
    #[serde(default)]
    pub username: Option<String>,
    /// The name the Member shows.
    pub display_name: String,
    /// The Member's role in this Space.
    pub role: String,
}

impl HostSpaceMember {
    /// Returns the email or username this Member signs in with.
    pub fn identifier(&self) -> &str {
        self.email
            .as_deref()
            .or(self.username.as_deref())
            .unwrap_or_default()
    }
}

/// Counts of what one Member's departure disposes, without names.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct DepartureImpact {
    /// Bots the Member owns.
    pub owned_bots: usize,
    /// Owned Bots other Members may use.
    pub shared_bots: usize,
    /// Standing Work other Members created on those Bots.
    pub affected_other_standing_work: usize,
    /// Shared Pages that move to the Space Owner as read-only.
    pub shared_pages_to_archive: usize,
    /// Private Pages that will be deleted.
    pub private_pages_deleted: usize,
    /// Groups whose owner must choose an in-group successor.
    pub groups_needing_successor: usize,
}

/// One Space invitation's Owner-facing metadata, without its token.
#[derive(Clone, Debug, Deserialize)]
pub struct HostSpaceInvitation {
    /// The immutable invitation identifier.
    pub id: String,
    /// The Space Owner who made it.
    pub created_by: String,
    /// When it was created, in microseconds since the Unix epoch.
    pub created_at: i64,
    /// When it stops being valid, in microseconds since the Unix epoch.
    pub expires_at: i64,
    /// When an Account consumed it.
    pub used_at: Option<i64>,
    /// When the Space Owner revoked it.
    pub revoked_at: Option<i64>,
    /// `pending`, `used`, `expired`, or `revoked`.
    pub status: String,
}

/// The public facts a Space invitation reveals before it is accepted.
#[derive(Clone, Debug, Deserialize)]
pub struct SpaceInvitationInfo {
    /// The Space's readable name.
    pub space_name: String,
    /// The Space's subdomain prefix.
    pub space_address: String,
    /// The inviting Owner's display name.
    pub inviter: String,
    /// The role the invitation grants.
    pub role: String,
}

/// One Space in the Operator's deployment directory.
#[derive(Clone, Debug, Deserialize)]
pub struct HostAdminSpace {
    /// The immutable identifier.
    pub id: String,
    /// The subdomain prefix.
    pub address: String,
    /// The name a person reads.
    pub name: String,
    /// The Owner's sign-in email.
    pub owner_email: String,
    /// `active`, `disabled`, or another deployment state.
    pub status: String,
    /// When the Space was logically deleted, in microseconds since the Unix epoch.
    #[serde(default)]
    pub deleted_at: Option<i64>,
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
        client::write_private(&credential_path()?, &serde_json::to_vec(self)?)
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
    crate::client::host_path()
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
        .map_err(reqwest::Error::without_url)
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

/// Requests a one-time password-reset code for a deployment Account.
pub async fn request_password_reset(url: &str, email: &str) -> Result<()> {
    let url = crate::computer::normalized_any_space_url(url)?;
    let origin = origin(&url)?;
    let response = client()
        .post(format!("{url}/api/host/password/request"))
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
        .post(format!("{url}/api/host/password/reset"))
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
        .post(format!("{}/api/host/email/verify/request", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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
        .post(format!("{}/api/host/email/verify", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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
        .map_err(reqwest::Error::without_url)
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
        .map_err(reqwest::Error::without_url)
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

/// Lists every deployment Account for an Operator.
pub async fn admin_accounts(credential: &HostCredential) -> Result<Vec<HostAdminAccount>> {
    let response = client()
        .get(format!("{}/api/host/admin/accounts", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let accounts = body["accounts"]
        .as_array()
        .context("no Accounts in the answer")?;
    accounts
        .iter()
        .cloned()
        .map(|account| serde_json::from_value(account).context("an Account does not fit"))
        .collect()
}

/// Disables or restores one deployment Account.
pub async fn set_account_disabled(
    credential: &HostCredential,
    id: &str,
    disabled: bool,
) -> Result<HostAdminAccount> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!("{}/api/host/admin/accounts/{id}", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({"disabled": disabled}))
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
pub async fn admin_spaces(credential: &HostCredential) -> Result<Vec<HostAdminSpace>> {
    let response = client()
        .get(format!("{}/api/host/admin/spaces", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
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

/// Disables or restores one deployment Space.
pub async fn set_space_disabled(
    credential: &HostCredential,
    id: &str,
    disabled: bool,
) -> Result<HostAdminSpace> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!("{}/api/host/admin/spaces/{id}", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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

/// Restores a deleted Space within seven days; its old credentials stay invalid.
pub async fn restore_deleted_space(credential: &HostCredential, id: &str) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}/api/host/admin/spaces/{id}/restore",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Releases a purged Space's address reservation for a new Space.
pub async fn release_sealed_address(credential: &HostCredential, address: &str) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}/api/host/admin/spaces/release-address",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({"address": address}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Lists Deployment hosted Providers and billing configuration (Operator only).
pub async fn admin_providers(credential: &HostCredential) -> Result<Value> {
    let response = client()
        .get(format!("{}/api/host/admin/providers", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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
pub async fn admin_add_provider(credential: &HostCredential, body: &Value) -> Result<Value> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}/api/host/admin/providers", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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

/// Removes one Deployment hosted Provider (Operator only).
pub async fn admin_delete_provider(credential: &HostCredential, id: &str) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!("{}/api/host/admin/providers/{id}", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Lists all Deployment hosted Models (Operator only).
pub async fn admin_models(credential: &HostCredential) -> Result<Value> {
    let response = client()
        .get(format!("{}/api/host/admin/models", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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
) -> Result<Value> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!("{}/api/host/admin/models/{id}", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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

/// Updates global Deployment billing policy (Operator only).
pub async fn admin_update_billing_config(
    credential: &HostCredential,
    patch: &Value,
) -> Result<Value> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!("{}/api/host/admin/billing/config", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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
pub async fn admin_credits(credential: &HostCredential) -> Result<Value> {
    let response = client()
        .get(format!("{}/api/host/admin/credits", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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

/// Returns one Space's credit balance and grant ledger (Operator only).
pub async fn admin_credit_detail(credential: &HostCredential, space_id: &str) -> Result<Value> {
    let response = client()
        .get(format!(
            "{}/api/host/admin/credits/{space_id}",
            credential.url
        ))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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

/// Grants Deployment credit to one Space (Operator only).
pub async fn admin_grant_credit(
    credential: &HostCredential,
    space_id: &str,
    amount_usd: &str,
    note: Option<&str>,
) -> Result<Value> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}/api/host/admin/credits/{space_id}/grant",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({"amount_usd": amount_usd, "note": note}))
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

/// Revokes remaining Deployment credit from one Space (Operator only).
pub async fn admin_revoke_credit(
    credential: &HostCredential,
    space_id: &str,
    amount_usd: &str,
    note: Option<&str>,
) -> Result<Value> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}/api/host/admin/credits/{space_id}/revoke",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({"amount_usd": amount_usd, "note": note}))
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

/// Suspends or resumes one Space's Deployment hosted Model access (Operator only).
pub async fn admin_set_credit_suspended(
    credential: &HostCredential,
    space_id: &str,
    suspended: bool,
) -> Result<Value> {
    let origin = origin(&credential.url)?;
    let response = client()
        .patch(format!(
            "{}/api/host/admin/credits/{space_id}",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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

/// Reads Deployment hosted Model usage analytics (Operator only).
pub async fn admin_usage(
    credential: &HostCredential,
    period: &str,
    space_id: Option<&str>,
) -> Result<Value> {
    let mut url = format!("{}/api/host/admin/usage?period={period}", credential.url);
    if let Some(space_id) = space_id {
        url.push_str("&space_id=");
        url.push_str(space_id);
    }
    let response = client()
        .get(url)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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

/// Creates an Account invitation and returns its one-time link.
pub async fn invite(credential: &HostCredential, quota: u32) -> Result<(String, HostInvitation)> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}/api/host/invitations", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({"quota": quota}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let url = body["url"]
        .as_str()
        .context("the deployment did not answer with an invitation link")?
        .to_owned();
    let invitation = serde_json::from_value(body["invitation"].clone())
        .context("the invitation does not fit")?;
    Ok((url, invitation))
}

/// Lists the deployment's Account invitations for an Operator.
pub async fn invitations(credential: &HostCredential) -> Result<Vec<HostInvitation>> {
    let response = client()
        .get(format!("{}/api/host/invitations", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let invitations = body["invitations"]
        .as_array()
        .context("no invitations in the answer")?;
    invitations
        .iter()
        .cloned()
        .map(|invitation| serde_json::from_value(invitation).context("an invitation does not fit"))
        .collect()
}

/// Revokes one unused Account invitation.
pub async fn revoke(credential: &HostCredential, id: &str) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .delete(format!("{}/api/host/invitations/{id}", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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
        .post(format!("{}/api/host/invitations/accept", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({"token": token}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let value = accepted(response)
        .await?
        .json::<serde_json::Value>()
        .await
        .context("the deployment did not answer with JSON")?;
    let account = serde_json::from_value(
        value
            .get("account")
            .cloned()
            .context("the deployment did not return the Account")?,
    )
    .context("the deployment returned an invalid Account")?;
    let consumed = value
        .get("consumed")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Ok((account, consumed))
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
        .map_err(reqwest::Error::without_url)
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
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Deletes one Space its Owner owns, reserving its address until release.
pub async fn delete_space(credential: &HostCredential, id: &str, name: &str) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}/api/host/spaces/{id}/delete", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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
    impact(credential, &format!("/api/host/spaces/{id}/leave-impact")).await
}

/// Reads what removing one Member would dispose, for the Space Owner.
pub async fn remove_impact(
    credential: &HostCredential,
    id: &str,
    account_id: &str,
) -> Result<DepartureImpact> {
    impact(
        credential,
        &format!("/api/host/spaces/{id}/members/{account_id}/remove-impact"),
    )
    .await
}

async fn impact(credential: &HostCredential, path: &str) -> Result<DepartureImpact> {
    let response = client()
        .get(format!("{}{path}", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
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
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!("{}/api/host/spaces/{id}/leave", credential.url))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let body: Value = response
            .json()
            .await
            .context("the deployment did not answer with JSON")?;
        if body["code"].as_str() == Some("cleanup_pending") {
            return Ok(true);
        }
        anyhow::bail!(
            "the Space could not be left: {}",
            body["message"]
                .as_str()
                .unwrap_or("the deployment refused the leave")
        );
    }
    accepted(response).await?;
    Ok(false)
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, StatusCode};
    use serde_json::json;

    use super::*;

    #[test]
    fn legacy_hosted_account_without_username_still_deserializes() {
        let account: HostAccount = serde_json::from_value(json!({
            "id": "account-1",
            "email": "owner@example.com",
            "email_verified": true,
            "display_name": "Owner",
            "is_operator": true,
            "space_quota": 3,
        }))
        .unwrap();
        assert_eq!(account.identifier(), "owner@example.com");
        assert_eq!(account.username, None);
    }

    #[test]
    fn local_account_with_null_email_uses_its_username() {
        let account: HostAccount = serde_json::from_value(json!({
            "id": "account-2",
            "email": null,
            "username": "alice",
            "email_verified": false,
            "display_name": "Alice",
            "is_operator": false,
            "space_quota": 1,
        }))
        .unwrap();
        assert_eq!(account.identifier(), "alice");
        assert_eq!(account.email, None);
    }

    #[tokio::test]
    async fn cleanup_pending_is_a_successful_leave_for_the_cli() {
        let app = axum::Router::new().route(
            "/api/host/spaces/space-1/leave",
            axum::routing::post(|| async {
                (
                    reqwest::StatusCode::SERVICE_UNAVAILABLE,
                    axum::Json(serde_json::json!({
                        "code": "cleanup_pending",
                        "message": "你已离开，清理将在后台完成",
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
            url: format!("http://{address}"),
            token: "root-token".to_owned(),
            account: HostAccount {
                id: "account-1".to_owned(),
                email: Some("member@example.com".to_owned()),
                username: None,
                email_verified: true,
                display_name: "Member".to_owned(),
                is_operator: false,
                space_quota: 1,
            },
        };
        assert!(
            leave_space(&credential, "space-1")
                .await
                .expect("the leave")
        );
        server.abort();
    }

    #[tokio::test]
    async fn space_invitation_client_lists_metadata_and_revokes_with_origin() {
        let app = axum::Router::new()
            .route(
                "/api/host/spaces/space-1/space-invitations",
                axum::routing::get(|headers: HeaderMap| async move {
                    assert_eq!(headers.get(COOKIE).unwrap(), "neha_host=root-token");
                    axum::Json(json!({
                        "invitations": [{
                            "id": "invitation-1",
                            "created_by": "owner-1",
                            "created_at": 1,
                            "expires_at": 2,
                            "used_at": null,
                            "revoked_at": null,
                            "status": "pending",
                        }]
                    }))
                }),
            )
            .route(
                "/api/host/spaces/space-1/space-invitations/invitation-1/revoke",
                axum::routing::post(|headers: HeaderMap| async move {
                    assert_eq!(headers.get(COOKIE).unwrap(), "neha_host=root-token");
                    let host = headers
                        .get(axum::http::header::HOST)
                        .unwrap()
                        .to_str()
                        .unwrap();
                    assert_eq!(
                        headers.get(ORIGIN).unwrap().to_str().unwrap(),
                        format!("http://{host}")
                    );
                    StatusCode::NO_CONTENT
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let credential = HostCredential {
            url: url.clone(),
            token: "root-token".to_owned(),
            account: HostAccount {
                id: "owner-1".to_owned(),
                email: Some("owner@example.com".to_owned()),
                username: None,
                email_verified: true,
                display_name: "Owner".to_owned(),
                is_operator: false,
                space_quota: 1,
            },
        };

        let invitations = space_invitations(&credential, "space-1")
            .await
            .expect("the invitation list");
        assert_eq!(invitations.len(), 1);
        assert_eq!(invitations[0].id, "invitation-1");
        assert_eq!(invitations[0].status, "pending");
        revoke_space_invitation(&credential, "space-1", "invitation-1")
            .await
            .expect("the revoke");
        server.abort();
    }
}

/// Lists the active Members of a Space its Owner owns.
pub async fn space_members(credential: &HostCredential, id: &str) -> Result<Vec<HostSpaceMember>> {
    let response = client()
        .get(format!("{}/api/host/spaces/{id}/members", credential.url))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let members = body["members"]
        .as_array()
        .context("no Members in the answer")?;
    members
        .iter()
        .cloned()
        .map(|member| serde_json::from_value(member).context("a Member does not fit"))
        .collect()
}

/// Removes one active Member from a Space its Owner owns. A pending cleanup
/// still means the removal committed and the Member lost access.
pub async fn remove_space_member(
    credential: &HostCredential,
    id: &str,
    account_id: &str,
) -> Result<bool> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}/api/host/spaces/{id}/members/{account_id}/remove",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
        let body: Value = response
            .json()
            .await
            .context("the deployment did not answer with JSON")?;
        if body["code"].as_str() == Some("cleanup_pending") {
            return Ok(true);
        }
        anyhow::bail!(
            "the Member could not be removed: {}",
            body["message"]
                .as_str()
                .unwrap_or("the deployment refused the removal")
        );
    }
    accepted(response).await?;
    Ok(false)
}

/// Removes one saved Space credential and clears it when it was selected.
pub fn forget_space_credential(id: &str) -> Result<()> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        anyhow::bail!("the Space identifier is not usable");
    }
    let state = client::host_path()?
        .parent()
        .context("the deployment state path has no parent")?
        .to_path_buf();
    if client::current_space_id()?.as_deref() == Some(id) {
        return client::forget_current();
    }
    let path = state.join("spaces").join(format!("{id}.json"));
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("cannot remove {}", path.display()));
        }
    }
    Ok(())
}

/// Creates a one-time invitation to an existing deployment Account.
pub async fn create_space_invitation(credential: &HostCredential, id: &str) -> Result<String> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}/api/host/spaces/{id}/invitations",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    body["url"]
        .as_str()
        .context("the deployment did not answer with an invitation link")
        .map(str::to_owned)
}

/// Lists a Space's invitation metadata for its Owner.
pub async fn space_invitations(
    credential: &HostCredential,
    id: &str,
) -> Result<Vec<HostSpaceInvitation>> {
    let response = client()
        .get(format!(
            "{}/api/host/spaces/{id}/space-invitations",
            credential.url
        ))
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    let invitations = body["invitations"]
        .as_array()
        .context("no invitations in the answer")?;
    invitations
        .iter()
        .cloned()
        .map(|invitation| serde_json::from_value(invitation).context("an invitation does not fit"))
        .collect()
}

/// Revokes one unused Space invitation for its Owner.
pub async fn revoke_space_invitation(
    credential: &HostCredential,
    id: &str,
    invitation_id: &str,
) -> Result<()> {
    let origin = origin(&credential.url)?;
    let response = client()
        .post(format!(
            "{}/api/host/spaces/{id}/space-invitations/{invitation_id}/revoke",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    accepted(response).await?;
    Ok(())
}

/// Looks up the public facts behind a Space invitation token.
pub async fn lookup_space_invitation(
    credential: &HostCredential,
    token: &str,
) -> Result<SpaceInvitationInfo> {
    let response = client()
        .post(format!(
            "{}/api/host/space-invitations/lookup",
            credential.url.trim_end_matches('/')
        ))
        .header(
            reqwest::header::COOKIE,
            cookie_header(&credential.url, &credential.token),
        )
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
        .post(format!("{url}/api/host/space-invitations/verify"))
        .header(ORIGIN, origin)
        .json(&serde_json::json!({"token": token, "email": email}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    body["verification_required"]
        .as_bool()
        .context("the deployment did not say whether email verification is required")
}

/// Creates and signs in a new Account from a Space invitation. The handoff URL
/// stays with the deployment: the CLI saves the root Session and sends the
/// person to Your Spaces to open the Space in a browser.
pub async fn register_space_invitation(
    url: &str,
    token: &str,
    email: &str,
    display_name: &str,
    password: &str,
    code: Option<&str>,
    local_name: Option<&str>,
) -> Result<(HostAccount, Option<HostCredential>, bool)> {
    let origin = origin(url)?;
    let mut body = serde_json::json!({
        "token": token,
        "email": email,
        "display_name": display_name,
        "password": password,
    });
    if let Some(code) = code {
        body["code"] = serde_json::json!(code);
    }
    if let Some(local_name) = local_name {
        body["local_name"] = serde_json::json!(local_name);
    }
    let response = client()
        .post(format!("{url}/api/host/space-invitations/register"))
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
    let name_taken =
        status == reqwest::StatusCode::CONFLICT && body["code"].as_str() == Some("name_taken");
    if !status.is_success() && !name_taken {
        let code = body["code"].as_str().unwrap_or("error");
        let message = body["message"]
            .as_str()
            .or(status.canonical_reason())
            .unwrap_or("no message");
        return Err(HostRefusal {
            status,
            code: code.to_owned(),
            message: message.to_owned(),
        }
        .into());
    }
    let account: HostAccount = serde_json::from_value(
        body.get("account")
            .cloned()
            .context("the deployment did not return the Account")?,
    )
    .context("the deployment returned an invalid Account")?;
    let credential = token.map(|token| HostCredential {
        url: url.to_owned(),
        token,
        account: account.clone(),
    });
    Ok((account, credential, name_taken))
}

/// Accepts a Space invitation and returns the one-time Space handoff URL.
pub async fn accept_space_invitation(
    credential: &HostCredential,
    token: &str,
    local_name: Option<&str>,
) -> Result<String> {
    let origin = origin(&credential.url)?;
    let mut body = serde_json::json!({"token": token});
    if let Some(local_name) = local_name {
        body["display_name"] = serde_json::json!(local_name);
    }
    let response = client()
        .post(format!(
            "{}/api/host/space-invitations/accept",
            credential.url
        ))
        .header(ORIGIN, origin)
        .header(COOKIE, cookie_header(&credential.url, &credential.token))
        .json(&body)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the deployment could not be reached")?;
    let body: Value = accepted(response)
        .await?
        .json()
        .await
        .context("the deployment did not answer with JSON")?;
    body["url"]
        .as_str()
        .context("the deployment did not answer with a handoff")
        .map(str::to_owned)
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
        .map_err(reqwest::Error::without_url)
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
    // Validate the origin before the request carries the one-time code.
    let space_url =
        crate::computer::normalized_any_space_url(&handoff_url.origin().ascii_serialization())?;
    let response = client()
        .get(handoff_url)
        .header(
            REFERER,
            format!("{}/", credential.url.trim_end_matches('/')),
        )
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context(client::SPACE_UNREACHABLE)?;
    let cookie = space_cookie(&response, &space.id)
        .context("the Space did not accept the handoff; sign in again")?;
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

fn space_cookie(response: &reqwest::Response, space_id: &str) -> Option<String> {
    let hosted = format!("__Host-neha_space_{space_id}");
    let plain = format!("neha_space_{space_id}");
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (name, value) = cookie.split_once('=')?;
            (name == hosted || name == plain)
                .then(|| value.split(';').next().unwrap_or("").to_owned())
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
    /// Whether the requested Space or invitation does not exist for this Owner.
    pub(crate) fn is_not_found(&self) -> bool {
        self.status == reqwest::StatusCode::NOT_FOUND
    }

    /// Whether the invitation was already used or revoked.
    pub(crate) fn is_space_invitation_not_pending(&self) -> bool {
        self.status == reqwest::StatusCode::CONFLICT && self.code == "invitation_not_pending"
    }

    /// Whether an Account already uses the requested email.
    pub(crate) fn is_account_exists(&self) -> bool {
        self.status == reqwest::StatusCode::CONFLICT && self.code == "account_exists"
    }

    /// Whether the Account must retry with a different Space display name.
    pub(crate) fn is_space_name_taken(&self) -> bool {
        self.status == reqwest::StatusCode::CONFLICT && self.code == "name_taken"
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
    let code = body["code"].as_str().unwrap_or("error");
    let message = body["message"]
        .as_str()
        .or(status.canonical_reason())
        .unwrap_or("no message");
    Err(HostRefusal {
        status,
        code: code.to_owned(),
        message: message.to_owned(),
    }
    .into())
}
