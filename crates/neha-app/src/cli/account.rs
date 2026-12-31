//! Account lifecycle, Sessions, Space Members, and invitations.

use std::io::{BufRead, IsTerminal as _, Write};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::deployment::DeploymentMode;
use neha::id::Id;
use neha::surface::CommandCall;
use neha_host::{
    AuthenticatorSetup, DeploymentConfig, DeviceApprovalResponse, SessionView, SpaceStatus,
};
use neha_record::state::UserView;
use neha_space::server::{SpaceDirectoryInvitation, SpaceDirectoryMember};
use neha_space_api::responses::UserRoleResult;

use crate::cli::resolve::confirm_destructive;
use crate::client::{self, Credential};
use crate::computer as computer_runtime;
use crate::direct::DirectTargetExt as _;
use crate::host::{
    self, HostCredential, InvitationLanding, InvitationLandingKind, LinkedIdentity, PasskeyView,
};

#[derive(Subcommand)]
pub(super) enum UserCommand {
    /// List the Space's Users and their roles.
    List {
        /// Print the User list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Change a User's role; only the Space Owner may.
    Role {
        /// The User's display name, or their identifier with --id.
        user: String,
        /// The role to give: admin or member.
        role: String,
        /// Read `user` as an identifier, not a display name.
        #[arg(long)]
        id: bool,
    },
    /// Transfer the Space to another User; only the Space Owner may.
    Transfer {
        /// The display name, or the identifier with --id, of the User who
        /// becomes the Owner.
        user: String,
        /// Read `user` as an identifier, not a display name.
        #[arg(long)]
        id: bool,
    },
    /// Remove another Account from this Space after an impact preview.
    Remove {
        /// The User's display name, or their identifier with --id.
        user: String,
        /// Read `user` as an identifier, not a display name.
        #[arg(long)]
        id: bool,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum SessionCommand {
    /// List the clients signed in as you.
    List {
        /// Print the session list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// End one of your sessions.
    Revoke {
        /// The session identifier from `neha account session list`.
        session: String,
    },
    /// End every other client session except this one.
    #[command(visible_alias = "revoke-other")]
    RevokeOthers,
}

#[derive(Subcommand)]
pub(super) enum InvitationCommand {
    /// Make an invitation link (or direct email invite); a link appears once.
    Create {
        /// A short label naming who the invitation is for, shown by `list`.
        #[arg(long = "for", visible_alias = "label")]
        r#for: Option<String>,
        /// Send a one-Account invitation to this email address (Hosted deployments only).
        #[arg(long, value_name = "EMAIL", conflicts_with_all = ["board", "group", "bot"])]
        to: Option<String>,
        /// Land the new Member on this Board, which you manage.
        #[arg(long, value_name = "ID", conflicts_with_all = ["group", "bot"])]
        board: Option<Id>,
        /// Land the new Member on this Group, which you manage.
        #[arg(long, value_name = "ID", conflicts_with = "bot")]
        group: Option<Id>,
        /// Land the new Member on this Bot, which you own.
        #[arg(long, value_name = "ID")]
        bot: Option<Id>,
        /// Maximum Accounts this link may admit (`0` for unlimited, up to 10000).
        /// A direct invitation admits one Account, so it takes no `--max-uses`.
        #[arg(long, default_value_t = 1, conflicts_with = "to")]
        max_uses: u32,
        /// Print the invitation metadata as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List the Space's invitations and their usage counts.
    List {
        /// Print the invitation list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke a pending invitation.
    Revoke {
        /// The invitation identifier.
        invitation: String,
    },
    /// Print a pending link invitation's link again; only its creator, a
    /// Space Owner, or an Admin may.
    Link {
        /// The invitation identifier from `neha invitation list`.
        invitation: String,
    },
    /// List Space invitations sent to your Account.
    Received {
        /// Print the deployment's JSON answer instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Join the Space a received invitation admits you to.
    Accept {
        /// The invitation identifier from `neha invitation received`.
        invitation: String,
        /// The display name to use in the Space when your usual one is taken.
        #[arg(long, value_name = "NAME")]
        display_name: Option<String>,
        /// Print the deployment's JSON answer instead of lines.
        #[arg(long)]
        json: bool,
    },
    /// Decline a Space invitation sent to your Account.
    Decline {
        /// The invitation identifier from `neha invitation received`.
        invitation: String,
    },
}

#[derive(Subcommand)]
pub(super) enum AuthenticatorCommand {
    /// Start an Authenticator for this account; the key to type into the app
    /// appears once.
    Setup,
    /// Turn the waiting Authenticator on with a code the app shows.
    Confirm {
        /// The six-digit code.
        code: String,
    },
    /// Remove this account's Authenticator with a code the app shows.
    Remove {
        /// The six-digit code.
        code: String,
    },
}

#[derive(Subcommand)]
pub(super) enum DeviceCommand {
    /// Approve a terminal or browser waiting to sign in.
    Approve {
        /// The code the CLI showed; omit it to type the code without leaving
        /// it in shell history.
        code: Option<String>,
    },
    /// Decline a pending terminal or browser device sign-in request.
    Deny {
        /// The code the CLI showed; omit it to type the code without leaving
        /// it in shell history.
        code: Option<String>,
    },
}

#[derive(Subcommand)]
pub(super) enum PasswordSubcommand {
    /// Reset a deployment Account password with an emailed code.
    Reset {
        /// The deployment Account email.
        #[arg(long)]
        email: String,
        /// The deployment root; defaults to the saved deployment.
        #[arg(long)]
        server: Option<String>,
        /// Read the six-digit code from this argument instead of the terminal.
        #[arg(long, hide = true)]
        code: Option<String>,
    },
}

#[derive(Subcommand)]
pub(super) enum EmailCommand {
    /// Verify this deployment Account's email address.
    Verify {
        /// Read the six-digit code from this argument instead of the terminal.
        #[arg(long, hide = true)]
        code: Option<String>,
    },
    /// Change this deployment Account's email address.
    Change {
        /// The new address.
        email: String,
        /// Read the current password from this argument instead of the terminal.
        #[arg(long, hide = true)]
        password: Option<String>,
        /// Read the Authenticator code from this argument instead of the terminal.
        #[arg(long, hide = true)]
        authenticator: Option<String>,
        /// Read the six-digit code from this argument instead of the terminal.
        #[arg(long, hide = true)]
        code: Option<String>,
    },
}

/// Account-scoped email verification and address change without raw secret flags.
#[derive(Subcommand)]
pub(super) enum AccountEmailCommand {
    /// Verify this deployment Account's email address.
    Verify {
        /// Read the six-digit code from this argument instead of the terminal.
        #[arg(long, hide = true)]
        code: Option<String>,
    },
    /// Change this deployment Account's email address.
    Change {
        /// The new address.
        email: String,
        /// Read the Authenticator code from this argument instead of the terminal.
        #[arg(long, hide = true)]
        authenticator: Option<String>,
        /// Read the six-digit code from this argument instead of the terminal.
        #[arg(long, hide = true)]
        code: Option<String>,
    },
}

#[derive(Subcommand)]
pub(super) enum AccountCommand {
    /// Show this Account's Credits balance, cross-Space hosted usage, and grant ledger.
    #[command(name = "credits", visible_alias = "billing")]
    Billing {
        /// Time window: today, 7d, month, 30d, or all.
        #[arg(long, default_value = "30d")]
        period: String,
        /// Print the deployment's JSON answer instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Change your password, or reset a forgotten deployment password.
    Password {
        #[command(subcommand)]
        command: Option<PasswordSubcommand>,
    },
    /// Verify or change this deployment Account's email address.
    Email {
        #[command(subcommand)]
        command: AccountEmailCommand,
    },
    /// Manage an Authenticator: the app that shows the code a sign-in asks
    /// for after the password.
    Authenticator {
        #[command(subcommand)]
        command: AuthenticatorCommand,
    },
    /// List or end the clients signed in as you.
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Redeem an Account invitation link or token to raise this Account's Space quota.
    Redeem {
        /// The Account invitation link or its token.
        link_or_token: String,
    },
    /// Manage the external identities linked to this Account.
    Identities {
        #[command(subcommand)]
        command: IdentitiesCommand,
    },
    /// Manage the Passkeys registered on this Account.
    Passkeys {
        #[command(subcommand)]
        command: PasskeysCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum PasskeysCommand {
    /// List the Passkeys registered on this Account.
    List {
        /// Print the deployment's JSON answer instead of lines.
        #[arg(long)]
        json: bool,
    },
    /// Rename one registered Passkey.
    Rename {
        /// The Passkey identifier from `neha account passkeys list`.
        passkey: String,
        /// Its new display name.
        name: String,
    },
    /// Remove one registered Passkey from this Account.
    Remove {
        /// The Passkey identifier from `neha account passkeys list`.
        passkey: String,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum IdentitiesCommand {
    /// List the external identities linked to this Account.
    List {
        /// Print the deployment's JSON answer instead of lines.
        #[arg(long)]
        json: bool,
    },
    /// Unlink an external identity from this Account.
    Unlink {
        /// The identity identifier from `neha account identities list`.
        identity: String,
        /// Unlink without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

/// The invitation kinds one `neha join` link can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InvitationKind {
    /// First Account and default Space setup.
    Setup,
    /// One Space Membership.
    Space,
    /// One Account's Space quota.
    Account,
}

/// Parses an invitation link without requiring the caller to know its kind.
fn invitation_link(link: &str) -> Result<(String, InvitationKind, String)> {
    let url = reqwest::Url::parse(link).context("the invitation link is not a URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.query().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("the invitation link must be one http(s) origin with a token fragment");
    }
    let kind = match url.path() {
        "/setup" => InvitationKind::Setup,
        "/space-invite" => InvitationKind::Space,
        "/invite" => InvitationKind::Account,
        _ => bail!("the link is not a setup, Space invitation, or Account invitation"),
    };
    let token = url
        .fragment()
        .filter(|token| !token.is_empty())
        .context("the invitation link has no token")?
        .to_owned();
    Ok((url.origin().ascii_serialization(), kind, token))
}

/// Joins a Deployment from a setup, Space invitation, or Account invitation.
pub(super) async fn join(link: &str, name: Option<&str>, email: Option<&str>) -> Result<()> {
    host::refuse_bot_shell_sign_in()?;
    let (url, kind, token) = invitation_link(link)?;
    let config = host::config(&url).await?;
    let saved = HostCredential::load().ok();
    let saved = saved.filter(|credential| credential.url == url);

    match kind {
        InvitationKind::Setup => {
            let identifier = if config.require_email {
                match email {
                    Some(email) => email.to_owned(),
                    None => read_secret_input("Email: ", "NEHA_EMAIL", None, "email address")?,
                }
            } else {
                match name {
                    Some(name) => name.to_owned(),
                    None => read_identifier(&config)?,
                }
            };
            let display_name = if config.require_email {
                match name {
                    Some(name) => name.to_owned(),
                    None => read_secret_input(
                        "Display name: ",
                        "NEHA_DISPLAY_NAME",
                        None,
                        "display name",
                    )?,
                }
            } else {
                identifier.clone()
            };
            let password = read_password()?;
            let credential = host::setup(
                &url,
                &token,
                &identifier,
                &display_name,
                &password,
                config.require_email,
            )
            .await?;
            finish_sign_in(credential, &config, None, None).await?;
        }
        InvitationKind::Space => {
            let invitation = host::lookup_space_invitation(&url, &token, saved.as_ref()).await?;
            println!(
                "Space: {} ({})",
                crate::cli::escape_text(&invitation.space_name),
                crate::cli::escape_text(&invitation.space_address)
            );
            println!("Inviter: {}", crate::cli::escape_text(&invitation.inviter));
            println!("Role: {}", crate::cli::escape_text(&invitation.role));
            if let Some(credential) = saved {
                let url = host::accept_space_invitation(&credential, &token, name).await?;
                finish_sign_in(
                    credential,
                    &config,
                    Some(&invitation.space_address),
                    Some(url),
                )
                .await?;
                return Ok(());
            }

            let identifier = if config.require_email {
                match email {
                    Some(email) => email.to_owned(),
                    None => read_secret_input("Email: ", "NEHA_EMAIL", None, "email address")?,
                }
            } else {
                match name {
                    Some(name) => name.to_owned(),
                    None => read_identifier(&config)?,
                }
            };
            let display_name = if config.require_email {
                match name {
                    Some(name) => name.to_owned(),
                    None => read_secret_input(
                        "Display name: ",
                        "NEHA_DISPLAY_NAME",
                        None,
                        "display name",
                    )?,
                }
            } else {
                identifier.clone()
            };
            let password = read_password()?;
            let email = config.require_email.then_some(identifier.as_str());
            let username = (!config.require_email).then_some(identifier.as_str());
            let code = if config.require_email {
                match host::verify_space_invitation(&url, &token, &identifier).await {
                    Ok(true) => {
                        println!(
                            "Sent a verification code to {}.",
                            crate::cli::escape_text(&identifier)
                        );
                        Some(read_secret_input(
                            "Space invitation code: ",
                            "NEHA_SPACE_CODE",
                            None,
                            "email code",
                        )?)
                    }
                    Ok(false) => None,
                    Err(error) if account_taken(&error) => {
                        let credential = sign_in_existing(&url, &identifier, &password).await?;
                        return accept_space_with_credential(
                            credential,
                            &config,
                            &token,
                            name,
                            &invitation.space_address,
                        )
                        .await;
                    }
                    Err(error) => return Err(error),
                }
            } else {
                None
            };
            match host::register_space_invitation(
                &url,
                &host::SpaceRegistration {
                    token: &token,
                    email,
                    username,
                    display_name: &display_name,
                    password: &password,
                    code: code.as_deref(),
                    local_name: name,
                },
            )
            .await
            {
                Ok((_account, Some(credential), name_taken, url)) => {
                    if name_taken {
                        credential.save()?;
                        bail!(
                            "the Account was created, but this Space already has that display name; run `neha space use {}` after choosing another Space name in the browser",
                            invitation.space_address
                        );
                    }
                    finish_sign_in(credential, &config, Some(&invitation.space_address), url)
                        .await?;
                }
                Ok((_account, None, _, _)) => {
                    bail!("the deployment did not issue a session; sign in again with `neha login`")
                }
                Err(error) if account_taken(&error) => {
                    let credential = sign_in_existing(&url, &identifier, &password).await?;
                    accept_space_with_credential(
                        credential,
                        &config,
                        &token,
                        name,
                        &invitation.space_address,
                    )
                    .await?;
                }
                Err(error) => return Err(error),
            }
        }
        InvitationKind::Account => {
            if let Some(mut credential) = saved {
                let (account, consumed) = host::accept(&credential, &token).await?;
                credential.account = account;
                credential.save()?;
                if consumed {
                    println!(
                        "Accepted. New Space quota: {}.",
                        credential.account.space_quota
                    );
                } else {
                    println!(
                        "The quota is already {}. The invitation was not used and remains valid.",
                        credential.account.space_quota
                    );
                }
                return Ok(());
            }
            if config.deployment_mode == Some(neha::deployment::DeploymentMode::Local) {
                bail!("Account invitations belong only to a multi-Space Hosted deployment");
            }
            let (email_value, username_value, display_name, code) = if config.require_email {
                let email = match email {
                    Some(email) => email.to_owned(),
                    None => read_secret_input("Email: ", "NEHA_EMAIL", None, "email address")?,
                };
                let display_name = match name {
                    Some(name) => name.to_owned(),
                    None => read_secret_input(
                        "Display name: ",
                        "NEHA_DISPLAY_NAME",
                        None,
                        "display name",
                    )?,
                };
                let quota = host::lookup_invitation(&url, &token).await?;
                println!("The invitation grants {quota} Spaces.");
                let code = if host::verify_invitation(&url, &token, &email).await? {
                    Some(read_secret_input(
                        "Account invitation code: ",
                        "NEHA_EMAIL_CODE",
                        None,
                        "email code",
                    )?)
                } else {
                    None
                };
                (Some(email), None, display_name, code)
            } else {
                let username = match name {
                    Some(name) => name.to_owned(),
                    None => read_secret_input("Username: ", "NEHA_USERNAME", None, "username")?,
                };
                let quota = host::lookup_invitation(&url, &token).await?;
                println!("The invitation grants {quota} Spaces.");
                (None, Some(username.clone()), username, None)
            };
            let password = read_password()?;
            let credential = host::redeem_invitation(
                &url,
                &token,
                email_value.as_deref(),
                username_value.as_deref(),
                &display_name,
                &password,
                code.as_deref(),
            )
            .await?;
            finish_sign_in(credential, &config, None, None).await?;
        }
    }
    print_credential_isolation_notice();
    Ok(())
}

async fn accept_space_with_credential(
    credential: HostCredential,
    config: &DeploymentConfig,
    token: &str,
    name: Option<&str>,
    space_address: &str,
) -> Result<()> {
    let url = host::accept_space_invitation(&credential, token, name).await?;
    finish_sign_in(credential, config, Some(space_address), Some(url)).await
}

async fn sign_in_existing(url: &str, identifier: &str, password: &str) -> Result<HostCredential> {
    let identifier = identifier.to_owned();
    let password = password.to_owned();
    match host::login(url, &identifier, &password).await? {
        host::LoginOutcome::SignedIn(credential) => Ok(credential),
        host::LoginOutcome::Authenticator { challenge } => {
            let code = read_secret_input(
                "Enter the six-digit code from the Authenticator: ",
                "NEHA_AUTHENTICATOR_CODE",
                None,
                "Authenticator code",
            )?;
            host::login_authenticator(url, &challenge, &code).await
        }
    }
}

fn account_taken(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<host::HostRefusal>()
        .is_some_and(|refusal| refusal.is_account_exists() || refusal.is_username_taken())
}

/// Signs in to a Deployment root with a password, email code, or device code.
pub(super) async fn login(
    name: Option<String>,
    url: Option<String>,
    password: bool,
    device_code: bool,
    email_code: bool,
    code: Option<String>,
) -> Result<()> {
    host::refuse_bot_shell_sign_in()?;
    let _ = password;
    if device_code && name.is_some() {
        bail!("--name signs in with a password or email code; leave it out with --device-code");
    }
    let server = match url {
        Some(server) => computer_runtime::normalized_any_space_url(&server)?,
        None => {
            HostCredential::load()
                .context("pass --url when this machine has no saved deployment")?
                .url
        }
    };
    let config = host::config(&server).await?;
    if device_code {
        return login_with_device_code(&server, &config).await;
    }
    if email_code {
        let email = match name {
            Some(email) => email.trim().to_owned(),
            None => read_secret_input("Email: ", "NEHA_EMAIL", None, "email address")?
                .trim()
                .to_owned(),
        };
        if email.is_empty() {
            bail!("an email address is required");
        }
        host::request_email_otp(&server, &email).await?;
        println!(
            "Sent a one-time sign-in code to {}.",
            crate::cli::escape_text(&email)
        );
        let otp = read_secret_input(
            "Email code: ",
            "NEHA_EMAIL_CODE",
            None,
            "email sign-in code",
        )?;
        let credential = match host::verify_email_otp(&server, &email, &otp, None).await? {
            host::LoginOutcome::SignedIn(credential) => credential,
            host::LoginOutcome::Authenticator { challenge } => {
                let totp = match code {
                    Some(code) => code,
                    None => read_secret_input(
                        "Enter the six-digit code from the Authenticator: ",
                        "NEHA_AUTHENTICATOR_CODE",
                        None,
                        "Authenticator code",
                    )?,
                };
                host::login_authenticator(&server, &challenge, &totp).await?
            }
        };
        finish_sign_in(credential, &config, None, None).await?;
        print_credential_isolation_notice();
        return Ok(());
    }
    if !config.password_login {
        bail!(
            "this deployment signs in with an external identity in the browser, so a password \
             cannot sign in here; run `neha login --device-code --url {server}` and approve the \
             code it prints in a browser"
        );
    }
    let identifier = match name {
        Some(name) => name,
        None => read_identifier(&config)?,
    };
    let password = read_password()?;
    let credential = match host::login(&server, &identifier, &password).await {
        Ok(host::LoginOutcome::SignedIn(credential)) => credential,
        Ok(host::LoginOutcome::Authenticator { challenge }) => {
            let code = match code {
                Some(code) => code,
                None => read_secret_input(
                    "Enter the six-digit code from the Authenticator: ",
                    "NEHA_AUTHENTICATOR_CODE",
                    None,
                    "Authenticator code",
                )?,
            };
            host::login_authenticator(&server, &challenge, &code).await?
        }
        Err(error) => {
            return Err(match local_password_hint(&config, &error, &server) {
                Some(hint) => error.context(hint),
                None => error,
            });
        }
    };
    finish_sign_in(credential, &config, None, None).await?;
    print_credential_isolation_notice();
    Ok(())
}

/// Returns the hint for a refused password sign-in on a Local Deployment.
///
/// A passwordless Local Owner cannot sign in with a password, and the server
/// answers every refused password sign-in the same way without revealing
/// whether the Account exists or has a password. The hint therefore speaks
/// conditionally and names the two ways a passwordless Owner can sign in.
fn local_password_hint(
    config: &DeploymentConfig,
    error: &anyhow::Error,
    server: &str,
) -> Option<String> {
    let local = config.deployment_mode == Some(DeploymentMode::Local)
        || (config.deployment_mode.is_none() && !config.require_email);
    let refused = error
        .downcast_ref::<host::HostRefusal>()
        .is_some_and(host::HostRefusal::is_unauthorized);
    (local && refused).then(|| {
        format!(
            "this Local account may have no password; run `neha login --device-code --url \
             {server}` or set a password in the desktop app under Devices & security → \
             Password & sign-in"
        )
    })
}

/// Signs in by pairing this machine with a self-hosted direct connect code.
pub(super) async fn login_with_connect(connect_stdin: bool) -> Result<()> {
    host::refuse_bot_shell_sign_in()?;
    let raw = if connect_stdin {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .context("cannot read the connect code from standard input")?;
        line.trim().to_owned()
    } else {
        rpassword::prompt_password("Connect code or link: ")
            .context("cannot read the connect code")?
            .trim()
            .to_owned()
    };
    if raw.is_empty() {
        bail!("no connect code was given");
    }
    if raw.len() > 16 * 1024 {
        bail!("the connect code is too large");
    }
    let text = crate::direct::extract_connect_code(&raw)
        .context("paste a neha-connect/1: code or a link that carries #p2p=")?;
    let code = neha_p2p::ConnectCodeV1::decode(&text)
        .context("the direct connect code is not valid or has expired")?;
    if code.computer_pair {
        bail!(
            "this code pairs a Remote Local Computer; run `neha computer pair --connect` instead"
        );
    }
    let device_name = computer_runtime::cli_session_name();
    let outcome = crate::direct::pair_with_code(&code, false, &device_name, None, None, None, None)
        .await
        .context("the Space refused the direct pairing")?;
    let token = outcome
        .token
        .context("the Space did not issue a session for this device")?;
    let account = outcome
        .account
        .context("the Space did not return the signed-in account")?;
    let direct = outcome.direct;
    let peer_origin = direct.peer_origin();
    let bridge = crate::direct::install_bridge(&direct)
        .await
        .context("the local bridge could not start")?;
    let credential = HostCredential {
        version: 1,
        kind: host::HostCredentialKind::Host,
        url: bridge.url.clone(),
        token,
        account,
        space_id: None,
        spaces: Vec::new(),
        direct: Some(direct.clone()),
    };
    let config = host::config(&credential.url)
        .await
        .context("the paired Space did not return its configuration")?;
    host::me(&credential)
        .await
        .context("the paired session cannot reach the Space")?;
    finish_sign_in(credential, &config, None, None).await?;
    // Persist a stable canonical origin rather than the ephemeral bridge port;
    // the next invocation starts a fresh bridge and rewrites the credential.
    let mut saved = HostCredential::load().context("the paired sign-in was not saved")?;
    saved.url = peer_origin.clone();
    for space in &mut saved.spaces {
        space.url = peer_origin.clone();
    }
    saved.direct = Some(direct);
    saved.save()?;
    print_credential_isolation_notice();
    Ok(())
}

/// Fetches the directory, preserves a still-valid selection, and saves once.
async fn finish_sign_in(
    mut credential: HostCredential,
    config: &DeploymentConfig,
    preferred: Option<&str>,
    opened_url: Option<String>,
) -> Result<()> {
    if let Ok(previous) = HostCredential::load()
        && previous.url == credential.url
    {
        credential.space_id = previous.space_id;
    }
    let spaces = host::spaces(&credential).await?;
    host::populate_spaces(&mut credential, config, &spaces)?;
    if let Some(preferred) = preferred {
        credential.space_id = credential
            .space(preferred)
            .or_else(|| {
                spaces
                    .iter()
                    .find(|space| space.space.address == preferred)
                    .and_then(|space| credential.space(&space.space.id.to_string()))
            })
            .map(|space| space.id.clone());
    } else if credential.space_id.is_none() {
        let active: Vec<_> = spaces
            .iter()
            .filter(|space| space.space.status == SpaceStatus::Active)
            .collect();
        if let Some(default) = config
            .default_space_id
            .map(|id| id.to_string())
            .as_deref()
            .and_then(|id| credential.space(id))
        {
            credential.space_id = Some(default.id.clone());
        } else if let [space] = active.as_slice() {
            credential.space_id = Some(space.space.id.to_string());
        }
    }
    credential.save()?;
    println!(
        "Signed in to {} as {}.",
        crate::direct::display_origin(&credential.url),
        crate::cli::escape_text(&credential.account.display_name)
    );
    if let Some(space) = credential.selected_space().cloned() {
        let opened = if let Some(url) = opened_url {
            let url = reqwest::Url::parse(&url).context("the invitation handoff is not a URL")?;
            let origin =
                crate::computer::normalized_any_space_url(&url.origin().ascii_serialization())?;
            host::space_from_handoff(
                &credential,
                space.id.parse().context("the saved Space id is invalid")?,
                &space.address,
                &origin,
            )
            .await
        } else {
            host::space_credential(
                &credential,
                space.id.parse().context("the saved Space id is invalid")?,
                &space.address,
            )
            .await
        };
        match opened {
            Ok(selected) => {
                if let Some(saved) = credential
                    .spaces
                    .iter_mut()
                    .find(|saved| saved.id == space.id)
                {
                    saved.local_user_id = Some(selected.account.id.to_string());
                    credential.save()?;
                }
                println!("Now using {} ({}).", space.name, space.address);
            }
            Err(error) => println!(
                "The Space could not be opened yet ({error}); run `neha space use {}`.",
                space.address
            ),
        }
    } else {
        println!("No Space selected. Run `neha space list`, then `neha space use <address>`.");
    }
    Ok(())
}

async fn login_with_device_code(server: &str, config: &DeploymentConfig) -> Result<()> {
    let token = client::random_secret();
    let poll_secret = client::random_secret();
    let started = client::start_device_login(
        server,
        &computer_runtime::cli_session_name(),
        &token,
        &poll_secret,
    )
    .await
    .context("the device login could not start")?;
    let minutes = (started.expires_in / 60).max(1);
    let code = computer_runtime::display_pairing_code(&started.code);
    println!(
        "  Code  {code}\n  Open  {}\n\n  Approve the sign-in there. The code works once and expires in {minutes} minutes.\n",
        started.verification_url
    );
    println!("Waiting for approval…");
    std::io::stdout()
        .flush()
        .context("cannot write the device-login instructions")?;
    let account = wait_for_device_approval(
        server,
        &started.device,
        &poll_secret,
        &started,
        std::io::stdout().is_terminal(),
    )
    .await?;
    let credential = HostCredential {
        version: 1,
        kind: host::HostCredentialKind::Host,
        url: server.to_owned(),
        token,
        account,
        space_id: None,
        direct: None,
        spaces: Vec::new(),
    };
    println!("Approved — signing in…");
    std::io::stdout()
        .flush()
        .context("cannot write the device-login approval")?;
    host::me(&credential)
        .await
        .context("the approved session cannot reach the Control Plane")?;
    finish_sign_in(credential, config, None, None).await?;
    print_credential_isolation_notice();
    Ok(())
}

const DEVICE_REPORT_INTERVAL: Duration = Duration::from_secs(60);

/// Keeps terminal liveness reports on the code's elapsed-time schedule.
struct DeviceLiveness {
    started: std::time::Instant,
    next_report: Duration,
}

impl DeviceLiveness {
    fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            next_report: DEVICE_REPORT_INTERVAL,
        }
    }

    /// Returns whether a report is due, skipping intervals a slow poll passed.
    fn due(&mut self, now: std::time::Instant) -> bool {
        let elapsed = now.duration_since(self.started);
        if elapsed < self.next_report {
            return false;
        }
        while self.next_report <= elapsed {
            self.next_report += DEVICE_REPORT_INTERVAL;
        }
        true
    }
}

/// Waits for a User to approve one device login, retrying transient failures.
async fn wait_for_device_approval(
    server: &str,
    device: &str,
    poll_secret: &str,
    started: &client::StartedDeviceLogin,
    report_liveness: bool,
) -> Result<host::HostAccount> {
    let Some(mut budget) = client::PollBudget::new(started.expires_in, started.interval) else {
        bail!("the deployment announced an unusable device-login lifetime");
    };
    let mut liveness = DeviceLiveness::new();
    loop {
        if report_liveness && liveness.due(std::time::Instant::now()) {
            let minutes = budget.remaining().as_secs() / 60;
            if minutes == 0 {
                println!("… less than a minute left");
            } else {
                println!("… {minutes} minutes left");
            }
        }
        let Some(timeout) = budget.request_timeout() else {
            bail!(
                "the device code expired before a User approved it; run \
                 `neha login --url {server} --device-code` again"
            );
        };
        let outcome = tokio::time::timeout(
            timeout,
            client::poll_device_login(server, device, poll_secret),
        )
        .await;
        let wait = match outcome {
            Ok(Ok(client::DeviceLoginPoll::Pending)) => budget.interval(),
            Ok(Ok(client::DeviceLoginPoll::Approved { account })) => return Ok(account),
            Ok(Ok(client::DeviceLoginPoll::Denied)) => bail!(
                "a User declined this sign-in; run `neha login --url {server} --device-code` \
                 again to ask once more"
            ),
            Ok(Ok(client::DeviceLoginPoll::Gone)) => bail!(
                "the device code expired or was replaced before a User approved it; run \
                 `neha login --url {server} --device-code` again"
            ),
            Ok(Err(error)) => {
                eprintln!("warning: a device-login poll failed; retrying: {error:#}");
                budget.retry_delay()
            }
            Err(_) => {
                eprintln!("warning: a device-login poll timed out; retrying");
                budget.retry_delay()
            }
        };
        let Some(wait) = budget.pause(wait) else {
            continue;
        };
        tokio::time::sleep(wait).await;
    }
}

/// Registers a new Account on a Deployment with open registration.
pub(super) async fn signup(
    url: String,
    email: Option<String>,
    username: Option<String>,
    name: Option<String>,
    code: Option<String>,
) -> Result<()> {
    host::refuse_bot_shell_sign_in()?;
    let server = computer_runtime::normalized_any_space_url(&url)?;
    let config = host::config(&server).await?;
    let (email, username) = if config.require_email {
        let email = match email {
            Some(email) => email.trim().to_owned(),
            None => read_secret_input("Email: ", "NEHA_EMAIL", None, "email address")?
                .trim()
                .to_owned(),
        };
        if email.is_empty() {
            bail!("an email address is required");
        }
        (Some(email), username)
    } else {
        let username = match username {
            Some(u) => u.trim().to_owned(),
            None => read_secret_input("Username: ", "NEHA_USERNAME", None, "username")?
                .trim()
                .to_owned(),
        };
        if username.is_empty() {
            bail!("a username is required");
        }
        (email, Some(username))
    };
    let display_name = name.or_else(|| {
        email
            .as_deref()
            .and_then(|e| e.split('@').next())
            .map(str::to_owned)
            .or_else(|| username.clone())
    });
    let password = read_password()?;
    let credential = host::register_open(
        &server,
        email.as_deref(),
        username.as_deref(),
        display_name.as_deref(),
        &password,
        code.as_deref(),
    )
    .await?;
    finish_sign_in(credential, &config, None, None).await?;
    print_credential_isolation_notice();
    Ok(())
}

/// Prints the live Account and, when selected, the live Space Membership.
pub(super) async fn whoami() -> Result<()> {
    let mut credential = HostCredential::load()?;
    credential.account = host::me(&credential).await?;
    credential.save()?;
    println!(
        "Account: {}",
        crate::cli::escape_text(&credential.account.display_name)
    );
    println!("Id: {}", credential.account.id);
    if let Some(identifier) = credential
        .account
        .email
        .as_deref()
        .or(credential.account.username.as_deref())
    {
        println!("Identifier: {}", crate::cli::escape_text(identifier));
    }
    println!(
        "Operator: {}",
        if credential.account.is_operator {
            "yes"
        } else {
            "no"
        }
    );
    let selected = Credential::load();
    let selected = if client::has_target() {
        Some(selected?)
    } else {
        selected.ok()
    };
    if let Some(space) = selected {
        let account = client::me(&space).await?;
        if let Some(entry) = credential
            .spaces
            .iter_mut()
            .find(|entry| entry.id == space.space_id.as_deref().unwrap_or_default())
        {
            entry.local_user_id = Some(account.id.to_string());
            credential.save()?;
        }
        println!("Space: {}", space.url);
        let selected = space
            .address
            .as_deref()
            .and_then(|address| credential.space(address))
            .or_else(|| credential.selected_space());
        if let Some(selected) = selected {
            println!("Space name: {}", selected.name);
        }
        println!("Membership: {}", account.role().as_str());
    }
    Ok(())
}

/// Parses a role; Space ownership moves only by transfer.
fn parse_role(text: &str) -> Result<neha::role::Role> {
    match text.parse::<neha::role::Role>() {
        Ok(neha::role::Role::Owner) => {
            bail!("the Space Owner role moves only by transfer; run `neha user transfer <user>`")
        }
        Ok(role) => Ok(role),
        Err(_) => bail!("a role is `admin` or `member`"),
    }
}

/// Resolves a display name or local User identifier against the Space directory.
async fn resolve_user(credential: &Credential, user: &str, by_id: bool) -> Result<Id> {
    let members = host::space_members(credential).await?;
    let named = members
        .iter()
        .find(|member| member.display_name.eq_ignore_ascii_case(user));
    let identified = user
        .parse::<Id>()
        .ok()
        .and_then(|id| members.iter().find(|member| member.local_user_id == id));
    let sign_in_identified = members
        .iter()
        .find(|member| member_identifier(member).eq_ignore_ascii_case(user));
    if by_id {
        let id = user
            .parse::<Id>()
            .context("an identifier looks like an Id")?;
        if identified.is_some() {
            return Ok(id);
        }
        bail!("no User has the identifier {user}");
    }
    match (named, identified.or(sign_in_identified)) {
        (Some(named), Some(identified)) if named.local_user_id != identified.local_user_id => {
            bail!(
                "{user} is both a display name and another User's identifier; pass --id to name the identifier"
            )
        }
        (Some(member), _) | (None, Some(member)) => Ok(member.local_user_id),
        (None, None) => bail!("no User is named {user}"),
    }
}

/// Returns the email or username a Space Member signs in with.
fn member_identifier(member: &SpaceDirectoryMember) -> &str {
    member
        .email
        .as_deref()
        .or(member.username.as_deref())
        .unwrap_or_default()
}

/// Prints the User list a Command surface answer carries.
fn print_users(users: &[UserView]) {
    for user in users {
        println!("{:<7} {}", user.role.as_str(), user.display_name);
    }
}

pub(super) async fn user(command: UserCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        UserCommand::List { json } => {
            let members = host::space_members(&credential).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&members)?);
                return Ok(());
            }
            for member in members {
                println!(
                    "{:<7} {}  {}",
                    member.role,
                    crate::cli::escape_text(&member.display_name),
                    member.local_user_id
                );
            }
        }
        UserCommand::Role { user, role, id } => {
            let role = parse_role(&role)?;
            let user = resolve_user(&credential, &user, id).await?;
            let result: UserRoleResult =
                client::command_typed(&credential, CommandCall::UserSetRole { user, role }).await?;
            println!("Changed the role. The Space's Users now are:");
            print_users(&result.users);
        }
        UserCommand::Transfer { user, id } => {
            let user = resolve_user(&credential, &user, id).await?;
            let result: UserRoleResult =
                client::command_typed(&credential, CommandCall::UserTransfer { user }).await?;
            println!("Transferred the Space. The Space's Users now are:");
            print_users(&result.users);
        }
        UserCommand::Remove { user, id, yes } => {
            if !yes && !std::io::stdin().is_terminal() {
                bail!(
                    "User removal is not confirmed: stdin is not a terminal; pass --yes to remove without a prompt"
                );
            }
            let members = host::space_members(&credential).await?;
            let local_id = resolve_user(&credential, &user, id).await?;
            let member = members
                .iter()
                .find(|member| member.local_user_id == local_id)
                .context("the User is no longer in this Space")?;
            if member.is_owner {
                bail!("the Space Owner cannot be removed");
            }
            let impact = host::space_remove_impact(&credential, &member.local_user_id.to_string())
                .await
                .ok();
            {
                let stdout = std::io::stdout();
                let mut output = stdout.lock();
                match impact {
                    Some(impact) => super::spaces::write_departure_impact(&mut output, &impact)?,
                    None => writeln!(
                        output,
                        "Departure impact is unavailable; the affected resource counts are unknown."
                    )?,
                }
                if !yes {
                    confirm_member_remove(member, &mut std::io::stdin().lock(), &mut output)?;
                }
            }
            let cleanup_pending =
                host::space_remove_member(&credential, &member.local_user_id.to_string()).await?;
            println!(
                "Removed {} ({}) from the Space.",
                crate::cli::escape_text(&member.display_name),
                crate::cli::escape_text(member_identifier(member))
            );
            println!(
                "Their access and sessions in this Space have ended; their Account and other Spaces are unchanged."
            );
            if cleanup_pending {
                println!("Member removed; resource cleanup will complete in the background.");
            } else {
                println!(
                    "Their Bots, Automations, Vault entries, personal MCP credentials, and Computers were cleaned up."
                );
                println!("Groups chose in-Group successors.");
                println!(
                    "Shared Pages moved to the Space Owner as read-only; private Pages were deleted."
                );
                println!("Returning to this Space requires a new invitation.");
            }
        }
    }
    Ok(())
}

fn confirm_member_remove(
    member: &SpaceDirectoryMember,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Remove {} ({}) from the Space?",
        crate::cli::escape_text(&member.display_name),
        crate::cli::escape_text(member_identifier(member))
    )?;
    writeln!(
        output,
        "Their access and sessions in this Space end immediately. Their Bots, Automations, Vault entries, personal MCP credentials, and Computers are cleaned up; Groups choose successors."
    )?;
    writeln!(
        output,
        "Shared Pages move to the Space Owner as read-only; private Pages are deleted. Their Account and other Spaces are unchanged. This cannot be undone; they need a new invitation to return."
    )?;
    write!(output, "Type the Member's identifier to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("User removal is not confirmed: no identifier was entered");
    }
    let answer = answer.strip_suffix('\n').unwrap_or(&answer);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    if answer != member_identifier(member) {
        bail!(
            "User removal is not confirmed: type the exact identifier {}",
            crate::cli::escape_text(member_identifier(member))
        );
    }
    Ok(())
}

pub(super) async fn session(command: SessionCommand) -> Result<()> {
    let credential = HostCredential::load()?;
    match command {
        SessionCommand::List { json } => {
            let sessions = host::sessions(&credential).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&sessions)?);
            } else {
                print_sessions(&sessions);
            }
        }
        SessionCommand::Revoke { session } => {
            let session = session
                .trim()
                .parse::<Id>()
                .context("that is not a session identifier")?;
            host::revoke_session(&credential, &session.to_string()).await?;
            println!("Signed that client out.");
        }
        SessionCommand::RevokeOthers => {
            host::revoke_other_sessions(&credential).await?;
            println!("Signed out all other clients; this session remains active.");
        }
    }
    Ok(())
}

/// Ends the Host Session and removes the unified credential.
pub(super) async fn logout(all: bool) -> Result<()> {
    let credential = HostCredential::load()?;
    host::logout(&credential, all).await?;
    HostCredential::forget()?;
    if all {
        println!("Signed out everywhere, including the deployment.");
    } else {
        println!("Signed out of {} and every saved Space.", credential.url);
    }
    Ok(())
}

pub(super) async fn password(command: Option<PasswordSubcommand>) -> Result<()> {
    host::refuse_bot_shell_account_command()?;
    if let Some(PasswordSubcommand::Reset {
        email,
        server,
        code,
    }) = command
    {
        return reset_password(&email, server.as_deref(), code.as_deref()).await;
    }
    let credential = HostCredential::load()?;
    let current = read_secret("Current password: ", "NEHA_PASSWORD")?;
    let new = read_secret("New password: ", "NEHA_NEW_PASSWORD")?;
    let again = read_secret("New password again: ", "NEHA_NEW_PASSWORD")?;
    if new != again {
        bail!("the new passwords do not match");
    }
    host::change_password(&credential, &current, &new).await?;
    println!("Changed the password. Your other clients were signed out.");
    Ok(())
}

pub(super) async fn email(command: EmailCommand) -> Result<()> {
    match command {
        EmailCommand::Verify { code } => {
            let mut credential = HostCredential::load()?;
            if credential.account.email_verified {
                println!(
                    "{} is already verified; no email verification is needed.",
                    host::identifier(&credential.account)
                );
                return Ok(());
            }
            host::request_email_verification(&credential).await?;
            println!(
                "Sent a verification code to {}.",
                host::identifier(&credential.account)
            );
            std::io::stdout()
                .flush()
                .context("cannot write the verification prompt")?;
            let code = read_secret_input(
                "Email verification code: ",
                "NEHA_EMAIL_CODE",
                code.as_deref(),
                "email verification",
            )?;
            credential.account = host::verify_email(&credential, &code).await?;
            credential.save()?;
            println!("Verified {}.", host::identifier(&credential.account));
            Ok(())
        }
        EmailCommand::Change {
            email,
            password,
            authenticator,
            code,
        } => {
            change_email(
                &email,
                password.as_deref(),
                authenticator.as_deref(),
                code.as_deref(),
            )
            .await
        }
    }
}

pub(super) async fn account(command: AccountCommand) -> Result<()> {
    match command {
        AccountCommand::Billing { period, json } => account_billing(&period, json).await,
        AccountCommand::Password { command } => password(command).await,
        AccountCommand::Email { command } => match command {
            AccountEmailCommand::Verify { code } => email(EmailCommand::Verify { code }).await,
            AccountEmailCommand::Change {
                email: next,
                authenticator,
                code,
            } => change_email(&next, None, authenticator.as_deref(), code.as_deref()).await,
        },
        AccountCommand::Authenticator { command } => authenticator(command).await,
        AccountCommand::Session { command } => session(command).await,
        AccountCommand::Redeem { link_or_token } => super::operator::accept(&link_or_token).await,
        AccountCommand::Identities { command } => identities(command).await,
        AccountCommand::Passkeys { command } => passkeys(command).await,
    }
}

async fn account_billing(period: &str, json_out: bool) -> Result<()> {
    let credential = HostCredential::load()?;
    let overview = host::account_billing(&credential, period).await?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&overview)?);
        return Ok(());
    }
    if let Some(credit) = &overview.credit {
        println!("Account Credits");
        println!(
            "  Remaining: {}  |  Granted: {}  |  Spent: {}",
            neha::usage::format_credits_remaining_with_unit(credit.remaining_micro_usd),
            neha::usage::format_credits_with_unit(credit.granted_micro_usd),
            neha::usage::format_credits_with_unit(credit.spent_micro_usd),
        );
        if credit.compute_spent_micro_usd > 0 || credit.model_spent_micro_usd > 0 {
            println!(
                "    Models {} · Computers {}",
                neha::usage::format_credits_with_unit(credit.model_spent_micro_usd),
                neha::usage::format_credits_with_unit(credit.compute_spent_micro_usd),
            );
        }
        if credit.suspended {
            println!("  Status:    suspended by Operator");
        } else if credit.global_paused {
            println!("  Status:    hosted Models paused by Operator");
        } else if credit.exhausted {
            println!("  Status:    exhausted");
        } else {
            println!("  Status:    active");
        }
        if let Some(url) = &credit.billing_support_url {
            println!("  Support:   {url}");
        }
    } else {
        println!("Account Credits: not enabled on this Deployment.");
    }
    println!(
        "\nUsage ({period}): total {} (Models {}, Computers {})",
        neha::usage::format_credits_with_unit(overview.usage.total_cost_micro_usd),
        neha::usage::format_credits_with_unit(overview.usage.model_cost_micro_usd),
        neha::usage::format_credits_with_unit(overview.usage.compute_cost_micro_usd),
    );
    if !overview.usage.by_space.is_empty() {
        println!("\nBy Space (credits):");
        println!(
            "  {:<22} {:<16} {:<12} {:<12} {:<12}",
            "SPACE", "ADDRESS", "MODELS", "COMPUTERS", "TOTAL"
        );
        for row in &overview.usage.by_space {
            let models = row
                .cost_micro_usd
                .saturating_sub(row.compute_cost_micro_usd);
            println!(
                "  {:<22} {:<16} {:<12} {:<12} {:<12}",
                super::escape_text(&row.space_name),
                super::escape_text(&row.space_address),
                neha::usage::format_credits(models),
                neha::usage::format_credits(row.compute_cost_micro_usd),
                neha::usage::format_credits(row.cost_micro_usd),
            );
        }
    }
    if !overview.grants.is_empty() {
        println!("\nLedger (credits):");
        for grant in &overview.grants {
            println!(
                "  {}  {:<12}  {}  {}",
                instant(Some(grant.created_at)),
                neha::usage::format_signed_credits(grant.amount_micro_usd),
                grant.kind,
                super::escape_text(grant.note.as_deref().unwrap_or("-")),
            );
        }
    }
    Ok(())
}

async fn passkeys(command: PasskeysCommand) -> Result<()> {
    let credential = HostCredential::load()?;
    match command {
        PasskeysCommand::List { json } => {
            let items: Vec<PasskeyView> = host::passkeys(&credential).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
                return Ok(());
            }
            if items.is_empty() {
                println!("No passkeys registered on this Account.");
                return Ok(());
            }
            for item in &items {
                let name = item.name.as_deref().unwrap_or("(unnamed)");
                println!(
                    "{}{}  {}  added {}  sessions={}",
                    if item.current_session { "* " } else { "  " },
                    crate::cli::escape_text(&item.id),
                    crate::cli::escape_text(name),
                    instant(Some(item.created_at)),
                    item.session_count
                );
            }
        }
        PasskeysCommand::Rename { passkey, name } => {
            host::rename_passkey(&credential, passkey.trim(), &name).await?;
            println!(
                "Renamed passkey {} to {}.",
                crate::cli::escape_text(passkey.trim()),
                crate::cli::escape_text(&name)
            );
        }
        PasskeysCommand::Remove { passkey, yes } => {
            confirm_destructive(
                yes,
                &format!(
                    "Remove passkey {}?",
                    crate::cli::escape_text(passkey.trim())
                ),
            )?;
            host::remove_passkey(&credential, passkey.trim()).await?;
            println!(
                "Removed passkey {}.",
                crate::cli::escape_text(passkey.trim())
            );
        }
    }
    Ok(())
}

async fn identities(command: IdentitiesCommand) -> Result<()> {
    let credential = HostCredential::load()?;
    match command {
        IdentitiesCommand::List { json } => {
            let answer = host::identities(&credential).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&answer)?);
            } else {
                print_identities(&answer.identities);
            }
        }
        IdentitiesCommand::Unlink { identity, yes } => {
            let identity = identity
                .trim()
                .parse::<Id>()
                .context("an identity identifier looks like an Id")?;
            let interactive = std::io::stdin().is_terminal();
            {
                let mut input = std::io::stdin().lock();
                let mut output = std::io::stdout().lock();
                confirm_identity_unlink(&identity, yes, interactive, &mut input, &mut output)?;
            }
            // Name only the sign-in methods this deployment can offer. A read
            // that fails keeps a neutral sentence rather than a command the
            // deployment would refuse.
            let password_login = host::config(&credential.url)
                .await
                .ok()
                .map(|config| config.password_login);
            match host::unlink_identity(&credential, &identity).await {
                Ok(()) => println!("Unlinked the external identity {identity}."),
                Err(error) if last_sign_in_method(&error) => match password_login {
                    Some(false) => bail!(
                        "this is the only way this Account can sign in; add another sign-in \
                         method in the browser (a passkey or another external provider) before \
                         unlinking it"
                    ),
                    Some(true) => bail!(
                        "this is the only way this Account can sign in; set a password with \
                         `neha account password` or add a passkey in the browser before unlinking it"
                    ),
                    None => bail!(
                        "this is the only way this Account can sign in; add another sign-in \
                         method in the browser before unlinking it"
                    ),
                },
                Err(error) if identity_missing(&error) => bail!(
                    "the external identity {identity} is not linked to this Account; it may \
                     belong to another Account or have been unlinked already"
                ),
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// Prints the external identities linked to the signed-in Account.
fn print_identities(identities: &[LinkedIdentity]) {
    if identities.is_empty() {
        println!("This Account has no linked external identities.");
        return;
    }
    for identity in identities {
        let email = identity
            .email
            .as_deref()
            .map(|email| format!("  {}", crate::cli::escape_text(email)))
            .unwrap_or_default();
        println!(
            "{}  {}{}  linked {}",
            identity.id,
            crate::cli::escape_text(&identity.display_name),
            email,
            instant(Some(identity.created_at))
        );
    }
}

/// Prints what unlinking stops and accepts only an explicit confirmation.
fn confirm_identity_unlink(
    identity: &Id,
    yes: bool,
    interactive: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !interactive {
        bail!(
            "unlinking an external identity is not confirmed: stdin is not a terminal; pass \
             --yes to unlink without a prompt"
        );
    }
    writeln!(
        output,
        "Unlink external identity {identity}? It can no longer sign in to this Account."
    )?;
    write!(output, "Type yes to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 || answer.trim() != "yes" {
        bail!("unlinking the external identity is not confirmed: answer yes to unlink it");
    }
    Ok(())
}

/// Whether the deployment refused because the Account would keep no way in.
fn last_sign_in_method(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<host::HostRefusal>()
        .is_some_and(host::HostRefusal::is_last_sign_in_method)
}

/// Whether the deployment knows no such identity for this Account.
fn identity_missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<host::HostRefusal>()
        .is_some_and(host::HostRefusal::is_identity_missing)
}

/// Changes the Account's email, proving the code the deployment sends.
async fn change_email(
    email: &str,
    password: Option<&str>,
    authenticator_code: Option<&str>,
    code: Option<&str>,
) -> Result<()> {
    let email = email.trim();
    let mut credential = HostCredential::load()?;
    let me = host::account_security(&credential).await?;
    if me
        .account
        .email
        .as_deref()
        .is_some_and(|current| current.eq_ignore_ascii_case(email))
    {
        bail!("that is already this Account's email");
    }
    let mut body = serde_json::Map::new();
    body.insert(
        "email".to_owned(),
        serde_json::Value::String(email.to_owned()),
    );
    if me.has_password {
        let password = read_secret_input(
            "Current password: ",
            "NEHA_CURRENT_PASSWORD",
            password,
            "current password",
        )?;
        body.insert("password".to_owned(), serde_json::Value::String(password));
    }
    if me.has_authenticator {
        let code = read_secret_input(
            "Authenticator code: ",
            "NEHA_AUTHENTICATOR_CODE",
            authenticator_code,
            "authenticator code",
        )?;
        body.insert("authenticator".to_owned(), serde_json::Value::String(code));
    }
    let answer = host::request_email_change(&credential, &serde_json::Value::Object(body)).await?;
    if let Some(account) = answer.account {
        credential.account = account;
        credential.save()?;
        println!("Changed the email to {}.", crate::cli::escape_text(email));
        return Ok(());
    }
    if !answer.sent {
        bail!("the deployment did not answer the email change");
    }
    println!("Sent a code to {}.", crate::cli::escape_text(email));
    std::io::stdout()
        .flush()
        .context("cannot write the email-change prompt")?;
    let code = read_secret_input("Email code: ", "NEHA_EMAIL_CODE", code, "email change")?;
    host::confirm_email_change(&credential, email, &code).await?;
    credential.account = host::me(&credential).await?;
    credential.save()?;
    println!(
        "Changed the email to {}. Other sessions were ended.",
        crate::cli::escape_text(email)
    );
    Ok(())
}

/// Resets a deployment Account password, then forgets the Session it revoked.
async fn reset_password(email: &str, server: Option<&str>, code: Option<&str>) -> Result<()> {
    let server = match server {
        Some(server) => computer_runtime::normalized_any_space_url(server)?,
        None => {
            HostCredential::load()
                .context("pass --server when this machine has no saved deployment")?
                .url
        }
    };
    host::request_password_reset(&server, email).await?;
    println!("If an Account exists for {email}, its reset code was sent by email.");
    let code = read_secret_input("Email code: ", "NEHA_RESET_CODE", code, "password reset")?;
    let new = read_secret_input(
        "New password: ",
        "NEHA_NEW_PASSWORD",
        None,
        "password reset",
    )?;
    host::reset_password(&server, email, &code, &new).await?;
    HostCredential::forget().context(
        "the password changed, but the saved deployment credential could not be removed",
    )?;
    println!(
        "Changed the password for {email}. Every session was signed out; run \
         `neha login --url {server} --name {email}` to sign in again."
    );
    Ok(())
}

/// Reads a secret without echoing it on a terminal; a pipe also works for
/// scripts. An explicit code wins over the environment, as it does for input.
pub(super) fn read_secret_input(
    prompt: &str,
    variable: &str,
    explicit: Option<&str>,
    purpose: &str,
) -> Result<String> {
    if let Some(value) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        return Ok(value.to_owned());
    }
    if let Ok(value) = std::env::var(variable)
        && !value.is_empty()
    {
        return Ok(value);
    }
    if !std::io::stdin().is_terminal() {
        print!("{prompt}");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line)? == 0 {
            bail!("no {purpose} input was provided");
        }
        return Ok(line
            .strip_suffix('\n')
            .unwrap_or(&line)
            .trim_end_matches('\r')
            .to_owned());
    }
    rpassword::prompt_password(prompt).with_context(|| format!("cannot read the {purpose} input"))
}

fn read_identifier(config: &DeploymentConfig) -> Result<String> {
    let (label, variable, purpose, missing) = if config.require_email {
        ("Email", "NEHA_EMAIL", "email address", "an email address")
    } else {
        ("Username", "NEHA_USERNAME", "username", "a username")
    };
    let identifier = read_secret_input(&format!("{label}: "), variable, None, purpose)?;
    if identifier.trim().is_empty() {
        bail!("{missing} is required");
    }
    Ok(identifier.trim().to_owned())
}

fn read_password() -> Result<String> {
    let password = read_secret("Password: ", "NEHA_PASSWORD")?;
    if password.len() < neha_host::MIN_PASSWORD_BYTES {
        bail!("a password is at least 8 characters");
    }
    Ok(password)
}

fn print_sessions(sessions: &[SessionView]) {
    if sessions.is_empty() {
        println!("No clients are signed in.");
        return;
    }
    for session in sessions {
        let label = if session.name.is_empty() {
            session.kind.clone()
        } else {
            format!("{} ({})", session.kind, session.name)
        };
        println!(
            "{}{}  {}  signed in {}  last seen {}",
            if session.current { "* " } else { "  " },
            session.id,
            label,
            instant(Some(session.created_at)),
            instant(Some(session.last_seen))
        );
    }
}

fn instant(microseconds: Option<i64>) -> String {
    microseconds
        .and_then(neha::time::Timestamp::from_microseconds)
        .map_or_else(|| "unknown".to_owned(), |at| at.to_string())
}

fn read_secret(prompt: &str, variable: &str) -> Result<String> {
    if let Ok(value) = std::env::var(variable)
        && !value.is_empty()
    {
        return Ok(value);
    }
    rpassword::prompt_password(prompt).context("cannot read the password")
}

/// The JSON answer `neha invitation create --json` prints.
#[derive(serde::Serialize)]
struct CreatedSpaceInvitationAnswer<'a> {
    /// The one-time link; absent for a direct invitation or an idempotent replay.
    url: Option<&'a str>,
    /// The invitation's secret-free metadata.
    invitation: &'a SpaceDirectoryInvitation,
}

/// The JSON answer `neha invitation accept --json` prints.
#[derive(serde::Serialize)]
struct AcceptedSpaceInvitationAnswer<'a> {
    /// The Space the Account joined, with its public URL.
    space: &'a host::SpaceView,
    /// The public Space address, never the one-time handoff URL.
    url: String,
}

/// Shared authoritative handler for `neha invitation create` and `neha space invite`.
pub(super) async fn create_space_invitation_cmd(
    label: Option<&str>,
    to: Option<&str>,
    board: Option<Id>,
    group: Option<Id>,
    bot: Option<Id>,
    max_uses: u32,
    json: bool,
) -> Result<()> {
    if to.is_some_and(|to| to.trim().is_empty()) {
        bail!("--to needs an email address");
    }
    if to.is_some() && max_uses != 1 {
        bail!("a direct invitation admits one Account; leave out --max-uses");
    }
    let landing = board
        .map(|id| InvitationLanding {
            kind: InvitationLandingKind::Board,
            id,
        })
        .or(group.map(|id| InvitationLanding {
            kind: InvitationLandingKind::Group,
            id,
        }))
        .or(bot.map(|id| InvitationLanding {
            kind: InvitationLandingKind::Bot,
            id,
        }));
    let label = label.map(str::trim).filter(|label| !label.is_empty());
    if let Some(label) = label
        && label.chars().count() > 64
    {
        bail!("--label is at most 64 characters");
    }
    let credential = Credential::load()?;
    let (url, invitation) =
        host::create_space_invitation(&credential, label, max_uses, to, landing)
            .await
            .map_err(|error| create_invitation_refusal(error, landing.is_some()))?;
    if json {
        let answer = CreatedSpaceInvitationAnswer {
            url: url.as_deref(),
            invitation: &invitation,
        };
        println!("{}", serde_json::to_string_pretty(&answer)?);
        return Ok(());
    }
    if let Some(url) = url {
        println!("Invitation: {url}");
    } else if let Some(to) = to {
        println!("Invitation sent to {}", crate::cli::escape_text(to));
    } else {
        println!("The invitation already exists; its one-time link is not available again.");
    }
    if let Some(landing) = landing {
        let kind = match landing.kind {
            InvitationLandingKind::Board => "Board",
            InvitationLandingKind::Group => "Group",
            InvitationLandingKind::Bot => "Bot",
        };
        println!("Landing: {kind} {}", landing.id);
    }
    println!("Expires: {}", instant(Some(invitation.expires_at)));
    let lands = match landing.map(|landing| landing.kind) {
        Some(InvitationLandingKind::Board) => " and lands on that Board",
        Some(InvitationLandingKind::Group) => " and lands on that Group",
        Some(InvitationLandingKind::Bot) => " and opens a Chat with that Bot",
        None => "",
    };
    if to.is_some() {
        println!("The invitation admits one Account as a Member{lands} when they sign in.");
    } else {
        match invitation.max_uses {
            0 => println!(
                "The link admits multiple Accounts as a Member{lands} until revoked or expired and is shown only once."
            ),
            1 => println!("The link admits one Account as a Member{lands} and is shown only once."),
            max => {
                println!(
                    "The link admits up to {max} Accounts as a Member{lands} and is shown only once."
                )
            }
        }
    }
    Ok(())
}

pub(super) async fn invitation(command: InvitationCommand) -> Result<()> {
    match command {
        InvitationCommand::Create {
            r#for,
            to,
            board,
            group,
            bot,
            max_uses,
            json,
        } => {
            create_space_invitation_cmd(
                r#for.as_deref(),
                to.as_deref(),
                board,
                group,
                bot,
                max_uses,
                json,
            )
            .await?;
        }
        InvitationCommand::List { json } => {
            let credential = Credential::load()?;
            let invitations: Vec<SpaceDirectoryInvitation> =
                host::space_invitations(&credential).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&invitations)?);
                return Ok(());
            }
            if invitations.is_empty() {
                println!("No invitations yet.");
            } else {
                for invitation in invitations {
                    let label = invitation.label.as_deref().unwrap_or("");
                    let kind = if invitation.kind.is_empty() {
                        "link"
                    } else {
                        invitation.kind.as_str()
                    };
                    let recipient = invitation
                        .recipient
                        .as_deref()
                        .map(crate::cli::escape_text)
                        .map(|recipient| format!("  recipient {recipient}"))
                        .unwrap_or_default();
                    let uses = if invitation.max_uses == 0 {
                        format!("{}/unlimited", invitation.use_count)
                    } else {
                        format!("{}/{}", invitation.use_count, invitation.max_uses)
                    };
                    println!(
                        "{}{}  {}{}  {}  uses {}  created {}  expires {}",
                        invitation.id,
                        if label.is_empty() {
                            String::new()
                        } else {
                            format!(" for {}", crate::cli::escape_text(label))
                        },
                        crate::cli::escape_text(kind),
                        recipient,
                        invitation.status,
                        uses,
                        instant(Some(invitation.created_at)),
                        instant(Some(invitation.expires_at))
                    );
                }
            }
        }
        InvitationCommand::Revoke { invitation } => {
            let credential = Credential::load()?;
            let invitation = invitation
                .parse::<Id>()
                .context("an invitation identifier looks like an Id")?;
            host::revoke_space_invitation_by_id(&credential, &invitation.to_string())
                .await
                .map_err(|error| invitation_refusal(error, InvitationList::Sent))?;
            println!("Revoked the invitation {invitation}.");
        }
        InvitationCommand::Link { invitation } => {
            let credential = Credential::load()?;
            let invitation = invitation
                .parse::<Id>()
                .context("an invitation identifier looks like an Id")?;
            let url = host::space_invitation_url(&credential, &invitation.to_string())
                .await
                .map_err(|error| invitation_refusal(error, InvitationList::Sent))?;
            println!("Invitation: {url}");
            println!(
                "Share it with the intended recipient; it stops working once the invitation is used, expires, or is revoked."
            );
        }
        InvitationCommand::Received { json } => {
            let credential = HostCredential::load()?;
            let received = host::received_space_invitations(&credential)
                .await
                .map_err(|error| invitation_refusal(error, InvitationList::Received))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&received)?);
                return Ok(());
            }
            if received.invitations.is_empty() {
                println!("No Space invitations received.");
                return Ok(());
            }
            println!(
                "{:<28} {:<20} {:<8} {:<26} ID",
                "SPACE", "INVITER", "ROLE", "EXPIRES"
            );
            for invitation in &received.invitations {
                println!(
                    "{:<28} {:<20} {:<8} {:<26} {}",
                    crate::cli::escape_text(&invitation.space_name),
                    crate::cli::escape_text(&invitation.inviter),
                    crate::cli::escape_text(&invitation.role),
                    instant(Some(invitation.expires_at)),
                    invitation.id,
                );
            }
        }
        InvitationCommand::Accept {
            invitation,
            display_name,
            json,
        } => {
            if display_name
                .as_deref()
                .is_some_and(|name| name.trim().is_empty())
            {
                bail!("--display-name needs a name");
            }
            let requested_name = display_name.as_deref().map(str::trim);
            let invitation = invitation
                .parse::<Id>()
                .context("an invitation identifier looks like an Id")?;
            let mut credential = HostCredential::load()?;
            let accepted = host::accept_received_space_invitation(
                &credential,
                &invitation.to_string(),
                requested_name,
            )
            .await
            .map_err(|error| invitation_refusal(error, InvitationList::Received))?;
            host::remember_accepted_space(&mut credential, &accepted).context(
                "the invitation was accepted, but the Space could not be saved; run `neha space list`",
            )?;
            if let Some(saved) = credential.selected_space().cloned()
                && let Ok(space_id) = saved.id.parse::<Id>()
                && let Ok(selected) =
                    host::space_from_handoff(&credential, space_id, &saved.address, &saved.url)
                        .await
                && let Some(entry) = credential
                    .spaces
                    .iter_mut()
                    .find(|entry| entry.id == saved.id)
            {
                entry.local_user_id = Some(selected.account.id.to_string());
                credential.save()?;
            }
            let public_url = host::accepted_space_url(&accepted)?;
            if json {
                let answer = AcceptedSpaceInvitationAnswer {
                    space: &accepted.space,
                    url: public_url,
                };
                println!("{}", serde_json::to_string_pretty(&answer)?);
            } else {
                println!(
                    "Joined {} ({}).",
                    crate::cli::escape_text(&accepted.space.space.name),
                    crate::cli::escape_text(&accepted.space.space.address)
                );
                println!("URL: {}", crate::cli::escape_text(&public_url));
            }
        }
        InvitationCommand::Decline { invitation } => {
            let invitation = invitation
                .parse::<Id>()
                .context("an invitation identifier looks like an Id")?;
            let credential = HostCredential::load()?;
            host::decline_received_space_invitation(&credential, &invitation.to_string())
                .await
                .map_err(|error| invitation_refusal(error, InvitationList::Received))?;
            println!("Declined the invitation {invitation}.");
        }
    }
    Ok(())
}

/// The invitation list a refusal recovery hint tells the caller to inspect.
#[derive(Clone, Copy)]
enum InvitationList {
    /// Invitations sent to this Account, listed by `neha invitation received`.
    Received,
    /// Invitations this Space sent, listed by `neha invitation list`.
    Sent,
}

impl InvitationList {
    fn command(self) -> &'static str {
        match self {
            Self::Received => "neha invitation received",
            Self::Sent => "neha invitation list",
        }
    }
}

/// Adds a recovery hint to a refusal from an invitation command.
fn create_invitation_refusal(error: anyhow::Error, has_landing: bool) -> anyhow::Error {
    if has_landing && let Some(refusal) = error.downcast_ref::<host::HostRefusal>() {
        match refusal.status() {
            reqwest::StatusCode::NOT_FOUND => {
                return error.context(
                    "the Space answers not found when --board, --group, or --bot names nothing you can read here, when your Account is not this Space's Owner or Admin, or when this Space has no invitation directory (run `neha whoami` for your role and `neha board list`, `neha group list`, or `neha bot list` for identifiers)",
                );
            }
            reqwest::StatusCode::FORBIDDEN => {
                return error.context(
                    "the Board or Group must be one you manage, or the Bot must be a shareable Bot you own in this Space",
                );
            }
            _ => {}
        }
    }
    invitation_refusal(error, InvitationList::Sent)
}

fn invitation_refusal(error: anyhow::Error, list: InvitationList) -> anyhow::Error {
    let Some(refusal) = error.downcast_ref::<host::HostRefusal>() else {
        return error;
    };
    match refusal.code() {
        "email_unverified" => {
            return error.context(
                "verify your email address first with `neha account email verify`, then run this command again",
            );
        }
        "name_taken" => {
            return error.context(
                "that display name is already taken in this Space; retry with `neha invitation accept <id> --display-name <name>`",
            );
        }
        "invitation_not_pending" => {
            return error.context(format!(
                "the invitation is no longer pending; run `{}`",
                list.command()
            ));
        }
        "membership_cleanup_pending" => {
            return error.context(
                "your previous Membership in this Space is still being cleaned up; wait a moment and run this command again",
            );
        }
        "already_member" => {
            return error.context(
                "that Account is already a Member of this Space; run `neha space list` to open it",
            );
        }
        "invitation_already_pending" => {
            return error.context(
                "an invitation for that recipient is already pending; revoke it with `neha invitation revoke <id>` or wait for the recipient to answer",
            );
        }
        "direct_invitations_unavailable" => {
            return error.context(
                "this deployment cannot send direct invitations; create an invitation link instead with `neha invitation create`",
            );
        }
        "invitation_limit_reached" => {
            return error.context(
                "this Space has reached its limit of pending direct invitations; wait for one to be accepted, declined, or expired",
            );
        }
        "invitation_not_link" => {
            return error.context(
                "a direct invitation has no link to copy; make a link invitation with `neha invitation create`",
            );
        }
        "invitation_url_unavailable" => {
            return error.context(
                "the Space cannot reissue this link; make a new link invitation with `neha invitation create`",
            );
        }
        _ => {}
    }
    if refusal.is_unauthorized() {
        return error.context(
            "the saved deployment session is no longer valid; run `neha login --url <root>`",
        );
    }
    if refusal.status() == reqwest::StatusCode::FORBIDDEN {
        return error.context(
            "only the invitation's creator or a Space Owner or Admin manages it; run `neha whoami` for your role",
        );
    }
    if refusal.status() == reqwest::StatusCode::NOT_FOUND {
        return error.context(format!(
            "the invitation was not found; run `{}`",
            list.command()
        ));
    }
    if refusal.status() == reqwest::StatusCode::CONFLICT {
        return error.context(format!(
            "the invitation is no longer pending; run `{}`",
            list.command()
        ));
    }
    error
}

pub(super) async fn authenticator(command: AuthenticatorCommand) -> Result<()> {
    let credential = HostCredential::load()?;
    match command {
        AuthenticatorCommand::Setup => {
            let started: AuthenticatorSetup = host::start_authenticator(&credential).await?;
            println!("Authenticator: {}", started.uri);
            println!("Key: {}", started.secret);
            println!("Scan the code or type the key into your Authenticator app, then run:");
            println!("  neha account authenticator confirm <code>");
            println!("The key is shown only once.");
        }
        AuthenticatorCommand::Confirm { code } => {
            host::confirm_authenticator(&credential, &code).await?;
            println!("Authenticator is on. A sign-in now asks for a code after the password.");
        }
        AuthenticatorCommand::Remove { code } => {
            host::remove_authenticator(&credential, &code).await?;
            println!("Authenticator removed.");
        }
    }
    Ok(())
}

pub(super) async fn device_command(command: DeviceCommand) -> Result<()> {
    let credential = HostCredential::load()?;
    let read_code = |code: Option<String>| -> Result<String> {
        match code {
            Some(code) => Ok(code),
            None => {
                print!("Enter the code the CLI showed: ");
                std::io::stdout()
                    .flush()
                    .context("cannot write the prompt")?;
                let mut line = String::new();
                std::io::stdin()
                    .lock()
                    .read_line(&mut line)
                    .context("cannot read the code")?;
                Ok(line.trim().to_owned())
            }
        }
    };
    match command {
        DeviceCommand::Approve { code } => {
            let code = read_code(code)?;
            println!(
                "This approves a terminal to act as {} on {}.",
                credential.account.display_name, credential.url
            );
            println!(
                "Only approve a terminal you just started. Its session lasts until it signs out; closing the terminal does not end it."
            );
            let result: DeviceApprovalResponse = host::approve_device(&credential, &code).await?;
            println!(
                "Approved a sign-in for {} on {}.",
                result.account.display_name, credential.url
            );
        }
        DeviceCommand::Deny { code } => {
            let code = read_code(code)?;
            host::deny_device(&credential, &code).await?;
            println!("Denied device sign-in request on {}.", credential.url);
        }
    }
    Ok(())
}

/// Tells a captured sign-in how to keep its credential out of another terminal.
fn print_credential_isolation_notice() {
    if !std::io::stdout().is_terminal() && std::env::var_os("NEHA_CREDENTIAL").is_none() {
        eprintln!(
            "Other terminals keep their own sign-ins; run with NEHA_CREDENTIAL=<file> to isolate this one."
        );
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use clap::Parser as _;
    use neha_host::DeploymentConfig;

    use super::{
        DEVICE_REPORT_INTERVAL, DeviceLiveness, EmailCommand, InvitationKind, invitation_link,
        local_password_hint,
    };
    use crate::cli::{Cli, Top};

    fn deployment_config(deployment_mode: Option<&str>, require_email: bool) -> DeploymentConfig {
        serde_json::from_value(serde_json::json!({
            "initialized": true,
            "ux_mode": "single",
            "address_mode": "single_origin",
            "require_email": require_email,
            "email_delivery": false,
            "email_otp_enabled": false,
            "registration_mode": "invite_only",
            "default_space_quota": 0,
            "passkey_enabled": false,
            "default_space_id": null,
            "root_origin": "http://neha.localhost",
            "domain": "neha.localhost",
            "deployment_mode": deployment_mode,
            "account": null,
        }))
        .expect("a DeploymentConfig")
    }

    #[test]
    fn a_refused_local_password_sign_in_suggests_the_passwordless_ways_in() {
        let refused = || {
            anyhow::Error::new(crate::host::HostRefusal::for_test(
                reqwest::StatusCode::UNAUTHORIZED,
            ))
        };
        let hint = local_password_hint(
            &deployment_config(Some("local"), false),
            &refused(),
            "http://neha.localhost:7777",
        )
        .expect("a Local hint");
        assert!(
            hint.contains("--device-code --url http://neha.localhost:7777"),
            "{hint}"
        );
        assert!(
            hint.contains("Devices & security → Password & sign-in"),
            "{hint}"
        );
        assert!(
            local_password_hint(
                &deployment_config(None, false),
                &refused(),
                "http://neha.localhost:7777",
            )
            .is_some(),
            "a Local server that predates deployment_mode still gets the hint"
        );
        assert!(
            local_password_hint(
                &deployment_config(Some("standalone"), true),
                &refused(),
                "https://neha.example",
            )
            .is_none(),
            "a Hosted refusal keeps its uniform answer"
        );
        assert!(
            local_password_hint(
                &deployment_config(Some("local"), false),
                &anyhow::Error::new(crate::host::HostRefusal::for_test(
                    reqwest::StatusCode::BAD_REQUEST,
                )),
                "http://neha.localhost:7777",
            )
            .is_none(),
            "only an unauthorized refusal is a possible passwordless Account"
        );
    }

    #[test]
    fn email_change_parses_the_new_address_and_the_code() {
        assert!(matches!(
            Cli::try_parse_from([
                "neha",
                "email",
                "change",
                "new@example.com",
                "--code",
                "123456",
            ])
            .unwrap()
            .command,
            Top::Email {
                command: EmailCommand::Change {
                    email,
                    password: None,
                    authenticator: None,
                    code: Some(code),
                },
            } if email == "new@example.com" && code == "123456"
        ));
    }

    #[test]
    fn one_join_command_recognizes_each_invitation_link() {
        for (path, kind) in [
            ("/setup", InvitationKind::Setup),
            ("/space-invite", InvitationKind::Space),
            ("/invite", InvitationKind::Account),
        ] {
            let (url, parsed, token) =
                invitation_link(&format!("https://neha.example{path}#secret")).unwrap();
            assert_eq!(url, "https://neha.example");
            assert_eq!(parsed, kind);
            assert_eq!(token, "secret");
        }
        assert!(invitation_link("https://neha.example/other#secret").is_err());
        assert!(invitation_link("https://neha.example/setup").is_err());
        assert!(invitation_link("https://user@neha.example/setup#secret").is_err());
    }

    #[test]
    fn a_slow_poll_does_not_move_the_next_liveness_deadline() {
        let started = std::time::Instant::now();
        let mut liveness = DeviceLiveness {
            started,
            next_report: DEVICE_REPORT_INTERVAL,
        };
        assert!(!liveness.due(started + DEVICE_REPORT_INTERVAL - Duration::from_secs(1)));
        assert!(liveness.due(started + DEVICE_REPORT_INTERVAL + Duration::from_secs(15)));
        assert!(!liveness.due(started + 2 * DEVICE_REPORT_INTERVAL - Duration::from_secs(1)));
        assert!(liveness.due(started + 2 * DEVICE_REPORT_INTERVAL));
    }

    #[test]
    fn invitation_refusal_maps_every_backend_code_and_list_hint() {
        use reqwest::StatusCode;

        use super::{InvitationList, invitation_refusal};
        use crate::host::HostRefusal;

        let map = |status, code, message, list| {
            let error = anyhow::Error::new(HostRefusal::for_test_code(status, code, message));
            format!("{:#}", invitation_refusal(error, list))
        };

        // Sent-invitation refusals (`invitation create --to`, `invitation revoke`,
        // and `invitation link`).
        for (status, code, message, hint) in [
            (
                StatusCode::BAD_REQUEST,
                "direct_invitations_unavailable",
                "this deployment does not offer direct invitations",
                "create an invitation link instead",
            ),
            (
                StatusCode::CONFLICT,
                "already_member",
                "that Account is already a Member of this Space",
                "already a Member of this Space",
            ),
            (
                StatusCode::CONFLICT,
                "invitation_already_pending",
                "an invitation for that recipient is already pending",
                "already pending",
            ),
            (
                StatusCode::CONFLICT,
                "invitation_limit_reached",
                "this Space has too many pending direct invitations",
                "limit of pending direct invitations",
            ),
            (
                StatusCode::CONFLICT,
                "invitation_not_pending",
                "the invitation is no longer pending",
                "the invitation is no longer pending; run `neha invitation list`",
            ),
            (
                StatusCode::CONFLICT,
                "conflict",
                "the invitation is no longer pending",
                "the invitation is no longer pending; run `neha invitation list`",
            ),
            (
                StatusCode::NOT_FOUND,
                "not_found",
                "the invitation was not found",
                "the invitation was not found; run `neha invitation list`",
            ),
            (
                StatusCode::CONFLICT,
                "invitation_not_link",
                "a direct invitation has no shareable link",
                "make a link invitation with `neha invitation create`",
            ),
            (
                StatusCode::CONFLICT,
                "invitation_url_unavailable",
                "the invitation link cannot be reissued",
                "make a new link invitation with `neha invitation create`",
            ),
            (
                StatusCode::FORBIDDEN,
                "forbidden",
                "only the invitation creator or a Space Owner or Admin can copy this link",
                "run `neha whoami` for your role",
            ),
        ] {
            let rendered = map(status, code, message, InvitationList::Sent);
            for expected in [code, message, hint] {
                assert!(rendered.contains(expected), "{code}: {rendered}");
            }
            assert!(
                !rendered.contains("neha invitation received"),
                "sent refusals never point at received: {code}: {rendered}"
            );
        }

        // Received-invitation refusals (`invitation received`, `accept`, `decline`).
        for (status, code, message, hint) in [
            (
                StatusCode::FORBIDDEN,
                "email_unverified",
                "verify your email before answering Space invitations",
                "neha account email verify",
            ),
            (
                StatusCode::CONFLICT,
                "name_taken",
                "that display name is already taken",
                "--display-name",
            ),
            (
                StatusCode::CONFLICT,
                "membership_cleanup_pending",
                "the previous Membership is still being cleaned up; try again",
                "wait a moment and run this command again",
            ),
            (
                StatusCode::CONFLICT,
                "already_member",
                "that Account is already a Member of this Space",
                "already a Member of this Space",
            ),
            (
                StatusCode::CONFLICT,
                "invitation_already_pending",
                "an invitation for that recipient is already pending",
                "already pending",
            ),
            (
                StatusCode::BAD_REQUEST,
                "direct_invitations_unavailable",
                "this deployment does not offer direct invitations",
                "create an invitation link instead",
            ),
            (
                StatusCode::CONFLICT,
                "invitation_limit_reached",
                "this Space has too many pending direct invitations",
                "limit of pending direct invitations",
            ),
            (
                StatusCode::CONFLICT,
                "invitation_not_pending",
                "the invitation is no longer pending",
                "the invitation is no longer pending; run `neha invitation received`",
            ),
            (
                StatusCode::CONFLICT,
                "conflict",
                "the invitation is no longer pending",
                "the invitation is no longer pending; run `neha invitation received`",
            ),
            (
                StatusCode::NOT_FOUND,
                "not_found",
                "the invitation was not found",
                "the invitation was not found; run `neha invitation received`",
            ),
            (
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "session expired",
                "neha login --url",
            ),
        ] {
            let rendered = map(status, code, message, InvitationList::Received);
            for expected in [code, message, hint] {
                assert!(rendered.contains(expected), "{code}: {rendered}");
            }
            assert!(
                !rendered.contains("neha invitation list"),
                "received refusals never point at sent: {code}: {rendered}"
            );
        }

        // Unmapped non-refusal errors pass through unchanged.
        let plain = invitation_refusal(anyhow::anyhow!("network down"), InvitationList::Sent);
        assert_eq!(plain.to_string(), "network down");
    }
}
