//! Account lifecycle, sessions, and identity management commands.

use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::CommandCall;
use serde_json::Value;

use crate::client::{self, Credential};
use crate::computer as computer_runtime;
use crate::host::{self, HostCredential};

#[derive(Subcommand)]
pub(super) enum UserCommand {
    /// List the Space's Users and their roles.
    List,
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
}

#[derive(Subcommand)]
pub(super) enum SessionCommand {
    /// List the clients signed in as you.
    List,
    /// End one of your sessions.
    Revoke {
        /// The session identifier from `neha session list`.
        session: String,
    },
}

#[derive(Subcommand)]
pub(super) enum InvitationCommand {
    /// Make a Space invitation link; the link appears once.
    Create {
        /// A short label naming who the Space invitation is for, shown by `list`.
        #[arg(long = "for")]
        r#for: Option<String>,
    },
    /// List the Space invitations that still admit one User.
    List,
    /// Revoke a pending Space invitation.
    Revoke {
        /// The Space invitation identifier.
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
    /// Remove another User's Authenticator, so that User signs in with the
    /// password alone. Only the Space Owner or an Admin may.
    Reset {
        /// The User's display name, or identifier with --id.
        user: String,
        /// Read `user` as an identifier.
        #[arg(long)]
        id: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum DeviceCommand {
    /// Approve a CLI waiting to sign in.
    Approve {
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
}

pub(super) async fn join(link: &str, name: &str) -> Result<()> {
    client::split_invite(link)?;
    let password = read_secret("Password: ", "NEHA_PASSWORD")?;
    let credential = client::join(link, name, &password).await?;
    credential.save()?;
    println!(
        "Joined {} as {} ({}).",
        credential.url,
        credential.account.display_name,
        role_of(&credential.account)
    );

    Ok(())
}

pub(super) async fn login(
    name: Option<String>,
    email: Option<String>,
    server: Option<String>,
    device_code: bool,
) -> Result<()> {
    if let Some(email) = email {
        if name.is_some() {
            bail!("--name signs in to one Space; use --email for a deployment Account");
        }
        if device_code {
            bail!("a deployment Account signs in with its password, not a device code");
        }
        return login_deployment(&server, &email).await;
    }
    let server = match server {
        Some(server) => computer_runtime::normalized_any_space_url(&server)?,
        None => {
            let saved =
                Credential::load().context("pass --server when this machine has no saved Space")?;
            computer_runtime::normalized_any_space_url(&saved.url)?
        }
    };
    if device_code {
        if name.is_some() {
            bail!("--name signs in with a password; leave it out with --device-code");
        }
        return login_with_device_code(server).await;
    }
    let name = name.context("pass --name (or --device-code) to sign in")?;
    let password = read_secret("Password: ", "NEHA_PASSWORD")?;
    let credential = match client::login(&server, &name, &password).await? {
        client::SignIn::SignedIn(credential) => credential,
        client::SignIn::CodeRequired(pending) => {
            // The password checked out; the account's Authenticator owes a
            // code before the Space makes a session.
            println!("{} has an Authenticator.", pending.display_name);
            let code = read_secret(
                "Enter the six-digit code from the Authenticator: ",
                "NEHA_AUTHENTICATOR_CODE",
            )?;
            client::login_with_code(&pending, &code).await?
        }
    };
    credential.save()?;
    println!(
        "Signed in to {} as {}.",
        credential.url, credential.account.display_name
    );
    print_credential_isolation_notice();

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

/// Signs in to the deployment root and selects a lone Space.
async fn login_deployment(server: &Option<String>, email: &str) -> Result<()> {
    let server = match server {
        Some(server) => computer_runtime::normalized_any_space_url(server)?,
        None => {
            host::HostCredential::load()
                .context("pass --server when this machine has no saved deployment")?
                .url
        }
    };
    let password = read_secret("Password: ", "NEHA_PASSWORD")?;
    let credential = host::login(&server, email, &password).await?;
    // Read the new directory before touching the old state: a transient
    // failure leaves a working previous sign-in intact.
    let spaces = host::spaces(&credential).await?;
    // A new root Session cannot use Space sessions from the previous one,
    // but a standalone pairing belongs to its own Space token and survives.
    client::forget_deployment_spaces()?;
    credential.save()?;
    println!(
        "Signed in to {} as {}.",
        credential.url, credential.account.display_name
    );
    print_credential_isolation_notice();
    let active: Vec<_> = spaces
        .iter()
        .filter(|space| space.status == "active")
        .collect();
    if let [space] = active.as_slice() {
        match host::space_credential(&credential, space).await {
            Ok(selected) => {
                selected.save_space()?;
                println!("Now using {} ({}).", space.name, space.address);
            }
            Err(error) => {
                println!(
                    "The Space could not be opened yet ({error}); run `neha space use {}`.",
                    space.address
                );
            }
        }
        return Ok(());
    }
    if active.is_empty() {
        println!("No Space yet. Run `neha space create <name>`.");
    } else {
        println!("Run `neha space list`, then `neha space use <address>`.");
    }
    Ok(())
}

/// Signs in from a terminal that has no password prompt, through a code.
///
/// The token is kept only after a User approves the code and the Space accepts
/// it for an authenticated command. A failed or cancelled login leaves any
/// saved credential untouched.
async fn login_with_device_code(server: String) -> Result<()> {
    let token = client::random_secret();
    let poll_secret = client::random_secret();
    let started = client::start_device_login(
        &server,
        &computer_runtime::cli_session_name(),
        &token,
        &poll_secret,
    )
    .await
    .context("the device login could not start")?;
    let minutes = (started.expires_in / 60).max(1);
    let code = computer_runtime::display_pairing_code(&started.code);
    let origin = server.trim_end_matches('/');
    println!(
        "  Code  {code}\n  Open  {origin}/device?code={code}\n\n  Approve the sign-in there. The code works once and expires in {minutes} minutes.\n"
    );
    println!("Waiting for approval…");
    std::io::stdout()
        .flush()
        .context("cannot write the device-login instructions")?;

    let account = wait_for_device_approval(
        &server,
        &started.device,
        &poll_secret,
        &started,
        std::io::stdout().is_terminal(),
    )
    .await?;
    let credential = Credential {
        url: server,
        token,
        account,
        space_id: None,
        address: None,
    };
    // The poll says a User approved this token; one authenticated command says
    // the Space accepts it. Only then replace the saved credential.
    println!("Approved — signing in…");
    std::io::stdout()
        .flush()
        .context("cannot write the device-login approval")?;
    client::command(&credential, CommandCall::ComputerList)
        .await
        .context("the approved session cannot reach the Space")?;
    credential.save()?;
    println!(
        "Signed in to {} as {}.",
        credential.url, credential.account.display_name
    );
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

    /// Returns whether a report is due, skipping any intervals a slow poll passed.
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

/// Waits for a User to approve one device login.
///
/// A transient poll failure backs off rather than failing the terminal: a
/// connection reset after approval must not leave an approved session unsaved.
/// Every request and sleep shares the code's one deadline.
async fn wait_for_device_approval(
    server: &str,
    device: &str,
    poll_secret: &str,
    started: &client::StartedDeviceLogin,
    report_liveness: bool,
) -> Result<client::SignedIn> {
    let Some(mut budget) = client::PollBudget::new(started.expires_in, started.interval) else {
        bail!("the Space announced an unusable device-login lifetime");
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
                 `neha login --server {server} --device-code` again"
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
                "a User declined this sign-in; run `neha login --server {server} --device-code` \
                 again to ask once more"
            ),
            Ok(Ok(client::DeviceLoginPoll::Gone)) => bail!(
                "the device code expired or was replaced before a User approved it; run \
                 `neha login --server {server} --device-code` again"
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

pub(super) async fn whoami() -> Result<()> {
    let credential = Credential::load()?;
    // A role can change while the CLI keeps its credential, so the Space
    // answers this rather than the account saved at sign-in.
    let account = client::me(&credential).await?;
    println!("Space: {}", credential.url);
    println!("Account: {}", account.display_name);
    println!("Id: {}", account.id);
    println!("Role: {}", role_of(&account));

    Ok(())
}

/// Prints the role an account holds in the Space.
fn role_of(account: &crate::client::SignedIn) -> &'static str {
    account.role().as_str()
}

/// Parses the role a `user role` command names.
fn parse_role(text: &str) -> Result<neha::role::Role> {
    match text.parse::<neha::role::Role>() {
        Ok(neha::role::Role::Owner) => {
            bail!("the Space Owner role moves only by transfer; run `neha user transfer <user>`")
        }
        Ok(role) => Ok(role),
        Err(_) => bail!("a role is `admin` or `member`"),
    }
}

/// Resolves the User a command names by display name or identifier.
///
/// A display name may itself look like an identifier, so the directory is read
/// first: an exact name wins, and only a name the directory does not hold is
/// read as the identifier of a User it lists. An argument that is both a
/// display name and another User's identifier is refused: the command names
/// the identifier with `--id` instead of guessing.
async fn resolve_user(credential: &Credential, user: &str, by_id: bool) -> Result<Id> {
    let result = client::command(credential, CommandCall::UserList).await?;
    let users = result
        .as_array()
        .with_context(|| "the answer carries no User list")?;
    // A name matches in any case, as it does at sign-in; the unique index
    // keeps one account per name however it is cased.
    let named = users.iter().find(|entry| {
        entry["display_name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(user))
    });
    let parsed = user.parse::<Id>().ok();
    let identified = parsed.and_then(|id| {
        users
            .iter()
            .find(|entry| entry["id"].as_str() == Some(id.to_string().as_str()))
    });
    let id_of = |entry: &Value| -> Result<Id> {
        entry["id"]
            .as_str()
            .with_context(|| "the answer's User has no Id")?
            .parse()
            .context("the answer's User has an invalid Id")
    };

    if by_id {
        let id = parsed.context("an identifier looks like an Id")?;
        if identified.is_some() {
            return Ok(id);
        }
        bail!("no User has the identifier {user}");
    }
    match (named, identified) {
        (Some(named), Some(identified)) if named["id"] != identified["id"] => bail!(
            "{user} is both a display name and another User's identifier; pass --id to name the identifier"
        ),
        (Some(entry), _) | (None, Some(entry)) => id_of(entry),
        (None, None) => bail!("no User is named {user}"),
    }
}

/// Prints the User list an answer carries.
fn print_users(result: &Value) -> Result<()> {
    let users = result
        .as_array()
        .with_context(|| "the answer carries no User list")?;
    for user in users {
        println!(
            "{:<7} {}",
            user["role"].as_str().unwrap_or("member"),
            user["display_name"].as_str().unwrap_or("-")
        );
    }

    Ok(())
}

pub(super) async fn user(command: UserCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        UserCommand::List => {
            let result = client::command(&credential, CommandCall::UserList).await?;
            print_users(&result)?;
        }
        UserCommand::Role { user, role, id } => {
            let role = parse_role(&role)?;
            let user = resolve_user(&credential, &user, id).await?;
            let result =
                client::command(&credential, CommandCall::UserSetRole { user, role }).await?;
            println!("Changed the role. The Space's Users now are:");
            print_users(&result["users"])?;
        }
        UserCommand::Transfer { user, id } => {
            let user = resolve_user(&credential, &user, id).await?;
            let result = client::command(&credential, CommandCall::UserTransfer { user }).await?;
            println!("Transferred the Space. The Space's Users now are:");
            print_users(&result["users"])?;
        }
    }

    Ok(())
}

pub(super) async fn session(command: SessionCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        SessionCommand::List => {
            let result = client::command(&credential, CommandCall::SessionList).await?;
            print_sessions(&result)?;
        }
        SessionCommand::Revoke { session } => {
            let session: Id = session
                .trim()
                .parse()
                .context("that is not a session identifier")?;
            client::command(&credential, CommandCall::SessionRevoke { session }).await?;
            println!("Signed that client out.");
        }
    }

    Ok(())
}

pub(super) async fn logout(all: bool) -> Result<()> {
    let credential = match Credential::load() {
        Ok(credential) => credential,
        Err(error) => {
            // A credential the Space already ended must not trap the terminal.
            // A target that does not resolve is an addressing error and
            // leaves every saved credential alone.
            if !client::has_target() {
                if host::HostCredential::load().is_ok() {
                    bail!(
                        "no Space selected; run `neha space logout` to end the deployment session ({error})"
                    );
                }
                client::forget_current()?;
            }
            return Err(error);
        }
    };
    let deployment = credential.space_id.is_some();
    let outcome = client::logout(&credential, all).await?;
    if deployment {
        // A delegated sign-out ends the deployment Session this Space used,
        // so every Space it opened is stale.
        client::forget_all_spaces()?;
        host::HostCredential::forget()?;
    } else {
        credential.forget()?;
    }
    match (all, outcome) {
        (true, client::LogoutOutcome::AlreadySignedOut) => {
            println!(
                "The Space had already ended this session, so other sessions were not ended here; \
                 the saved credential is removed."
            );
        }
        (true, client::LogoutOutcome::SignedOut) if deployment => {
            println!("Signed out everywhere, including the deployment.");
        }
        (true, client::LogoutOutcome::SignedOut) => println!("Signed out everywhere."),
        (false, client::LogoutOutcome::AlreadySignedOut) => {
            println!("The Space had already ended this session; the saved credential is removed.");
        }
        (false, client::LogoutOutcome::SignedOut) if deployment => {
            println!("Signed out of the deployment and every saved Space.");
        }
        (false, client::LogoutOutcome::SignedOut) => println!("Signed out."),
    }

    Ok(())
}

pub(super) async fn password(command: Option<PasswordSubcommand>) -> Result<()> {
    if let Some(PasswordSubcommand::Reset {
        email,
        server,
        code,
    }) = command
    {
        return reset_password(&email, server.as_deref(), code.as_deref()).await;
    }
    let credential = Credential::load()?;
    let current = read_secret("Current password: ", "NEHA_PASSWORD")?;
    let new = read_secret("New password: ", "NEHA_NEW_PASSWORD")?;
    let again = read_secret("New password again: ", "NEHA_NEW_PASSWORD")?;
    if new != again {
        bail!("the new passwords do not match");
    }
    client::command(&credential, CommandCall::PasswordChange { current, new }).await?;
    println!("Changed the password. Your other clients were signed out.");

    Ok(())
}

pub(super) async fn email(command: EmailCommand) -> Result<()> {
    let EmailCommand::Verify { code } = command;
    let mut credential = HostCredential::load()?;
    if credential.account.email_verified {
        println!(
            "{} is already verified; no email verification is needed.",
            credential.account.identifier()
        );
        return Ok(());
    }

    host::request_email_verification(&credential).await?;
    println!(
        "Sent a verification code to {}.",
        credential.account.identifier()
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
    println!("Verified {}.", credential.account.identifier());

    Ok(())
}

/// Resets a deployment Account password, then forgets the sessions it revoked.
async fn reset_password(email: &str, server: Option<&str>, code: Option<&str>) -> Result<()> {
    let server = match server {
        Some(server) => computer_runtime::normalized_any_space_url(server)?,
        None => {
            host::HostCredential::load()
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
    client::forget_all_spaces()
        .context("the password changed, but the saved Space credentials could not be removed")?;
    println!(
        "Changed the password for {email}. Every session was signed out; run \
         `neha login --email {email} --server {server}` to sign in again."
    );

    Ok(())
}

/// Reads a secret without echoing it on a terminal; a pipe also works for
/// scripts. An explicit code wins over the environment, as it does for input.
fn read_secret_input(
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

fn print_sessions(result: &Value) -> Result<()> {
    let sessions = result
        .as_array()
        .with_context(|| "the answer carries no session list")?;
    if sessions.is_empty() {
        println!("No clients are signed in.");
        return Ok(());
    }
    for session in sessions {
        let kind = session["kind"].as_str().unwrap_or("unknown");
        let name = session["name"].as_str().unwrap_or("");
        let label = if name.is_empty() {
            kind.to_owned()
        } else {
            format!("{kind} ({name})")
        };
        let current = session["current"].as_bool().unwrap_or(false);
        println!(
            "{}{}  {}  signed in {}  last seen {}",
            if current { "* " } else { "  " },
            session["id"].as_str().unwrap_or("-"),
            label,
            instant(session["created_at"].as_i64()),
            instant(session["last_seen"].as_i64()),
        );
    }

    Ok(())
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

pub(super) async fn invitation(command: InvitationCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        InvitationCommand::Create { r#for } => {
            // A labeled invitation is a newer command; the unlabelled one
            // stays on the wire an older Space already speaks.
            let label = r#for
                .map(|label| label.trim().to_owned())
                .filter(|label| !label.is_empty());
            let command = match label {
                Some(label) => CommandCall::InvitationCreateLabeled { label },
                None => CommandCall::InvitationCreate,
            };
            let result = client::command(&credential, command).await?;
            let secret = result["secret"]
                .as_str()
                .with_context(|| "the answer carries no Space invitation secret")?;
            let base = credential.url.trim_end_matches('/');
            println!("Space invitation: {base}/invite#{secret}");
            println!(
                "Expires: {}",
                result["invitation"]["expires_at"]
                    .as_str()
                    .unwrap_or("unknown")
            );
            println!(
                "The Space invitation link admits one new User as a Member and is shown only once."
            );
        }
        InvitationCommand::List => {
            let result = client::command(&credential, CommandCall::InvitationList).await?;
            let invitations = result
                .as_array()
                .with_context(|| "the answer carries no Space invitation list")?;
            for invitation in invitations {
                let label = invitation["label"].as_str().unwrap_or("");
                // Another Admin chose the label; the Space refuses one a
                // list cannot show, and a terminal still reads no control
                // character in it as a command.
                let label: String = label
                    .chars()
                    .map(|character| {
                        if character.is_control() {
                            format!("\\x{:02x}", u32::from(character))
                        } else {
                            character.to_string()
                        }
                    })
                    .collect();
                println!(
                    "{}{} expires {}",
                    invitation["id"].as_str().unwrap_or("-"),
                    if label.is_empty() {
                        String::new()
                    } else {
                        format!(" for {label}")
                    },
                    invitation["expires_at"].as_str().unwrap_or("-")
                );
            }
        }
        InvitationCommand::Revoke { invitation } => {
            let invitation: Id = invitation
                .parse()
                .with_context(|| "a Space invitation identifier looks like an Id")?;
            client::command(&credential, CommandCall::InvitationRevoke { invitation }).await?;
            println!("Revoked the Space invitation {invitation}.");
        }
    }

    Ok(())
}

pub(super) async fn authenticator(command: AuthenticatorCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        AuthenticatorCommand::Setup => {
            let started = client::command(&credential, CommandCall::AuthenticatorStart).await?;
            println!("Authenticator: {}", started["uri"].as_str().unwrap_or("-"));
            println!("Key: {}", started["secret"].as_str().unwrap_or("-"));
            println!("Scan the code or type the key into your Authenticator app, then run:");
            println!("  neha authenticator confirm <code>");
            println!("The key is shown only once.");
        }
        AuthenticatorCommand::Confirm { code } => {
            client::command(&credential, CommandCall::AuthenticatorConfirm { code }).await?;
            println!("Authenticator is on. A sign-in now asks for a code after the password.");
        }
        AuthenticatorCommand::Remove { code } => {
            client::command(&credential, CommandCall::AuthenticatorRemove { code }).await?;
            println!("Authenticator removed.");
        }
        AuthenticatorCommand::Reset { user, id } => {
            let user = resolve_user(&credential, &user, id).await?;
            client::command(&credential, CommandCall::AuthenticatorReset { user }).await?;
            println!("Authenticator reset for {user}.");
        }
    }

    Ok(())
}

pub(super) async fn device_command(command: DeviceCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        DeviceCommand::Approve { code } => {
            let code = match code {
                Some(code) => code,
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
                    line.trim().to_owned()
                }
            };
            println!(
                "This approves a terminal to act as {} on {}.",
                credential.account.display_name, credential.url
            );
            println!(
                "Only approve a terminal you just started. Its session lasts until it signs out; closing the terminal does not end it, and this milestone has no device list to remove it."
            );
            let result = client::command(&credential, CommandCall::DeviceApprove { code }).await?;
            let account = result["account"]["display_name"]
                .as_str()
                .unwrap_or(&credential.account.display_name);
            println!("Approved a sign-in for {} on {}.", account, credential.url);
        }
    }

    Ok(())
}

#[cfg(test)]
mod device_liveness_tests {
    use std::time::Duration;

    use super::{DEVICE_REPORT_INTERVAL, DeviceLiveness};

    #[test]
    fn a_slow_poll_does_not_move_the_next_liveness_deadline() {
        let started = std::time::Instant::now();
        let mut liveness = DeviceLiveness {
            started,
            next_report: DEVICE_REPORT_INTERVAL,
        };
        assert!(!liveness.due(started + DEVICE_REPORT_INTERVAL - Duration::from_secs(1)));
        // The first report is late, but the next deadline stays at two minutes.
        assert!(liveness.due(started + DEVICE_REPORT_INTERVAL + Duration::from_secs(15)));
        assert!(!liveness.due(started + 2 * DEVICE_REPORT_INTERVAL - Duration::from_secs(1)));
        assert!(liveness.due(started + 2 * DEVICE_REPORT_INTERVAL));
    }
}
