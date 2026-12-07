//! The multi-Space deployment commands: list, create, use, invite, join, rename, leave, delete, sign out.

use std::io::{BufRead, IsTerminal as _, Write};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::time::Timestamp;

use crate::client;
use crate::host::{self, HostCredential, HostSpace, HostSpaceInvitation, HostSpaceMember};

#[derive(Subcommand)]
pub(super) enum SpaceCommand {
    /// List every saved Space and mark the selected one.
    List,
    /// Create a Space and make its owner Membership.
    Create {
        /// The name people read.
        name: String,
        /// The address prefix; leave it out to let the deployment choose.
        #[arg(long)]
        address: Option<String>,
    },
    /// Open a Space and keep its credential for other commands.
    Use {
        /// The address, identifier, URL, or name from `neha space list`.
        space: String,
    },
    /// Create a one-time Space invitation to a Space you own or administer.
    Invite {
        /// The Space address or identifier from `neha space list`.
        space: String,
        /// List Space invitation metadata instead of creating one.
        #[arg(long, conflicts_with = "revoke")]
        list: bool,
        /// Revoke the Space invitation with this identifier.
        #[arg(long, value_name = "ID", conflicts_with = "list")]
        revoke: Option<String>,
    },
    /// List the active Members of a Space you own or administer.
    Members {
        /// The Space address or identifier from `neha space list`.
        space: String,
    },
    /// Manage the Members of a Space you own or administer.
    Member {
        #[command(subcommand)]
        command: MemberCommand,
    },
    /// Accept a Space invitation and print the browser handoff URL.
    Accept {
        /// The Space invitation link or its token.
        link_or_token: String,
        /// Your display name in this Space; defaults to the deployment Account name.
        #[arg(long)]
        name: Option<String>,
    },
    /// Create a deployment Account from a Space invitation and sign in.
    Register {
        /// The Space invitation link or its token.
        link_or_token: String,
        /// The deployment Account email.
        #[arg(long)]
        email: String,
        /// Your deployment Account display name.
        #[arg(long)]
        name: String,
        /// Your display name in this Space; defaults to the Account name.
        #[arg(long)]
        local_name: Option<String>,
        /// The six-digit email code, when the deployment requires verification.
        #[arg(long, hide = true)]
        code: Option<String>,
    },
    /// Rename a Space; its address stays.
    Rename {
        /// The address, identifier, or name from `neha space list`.
        space: String,
        /// The new name.
        name: String,
    },
    /// Leave a Space you joined; the Space Owner cannot leave.
    Leave {
        /// The address or identifier from `neha space list`.
        space: String,
        /// Leave without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Delete a Space you own; its address stays permanently reserved.
    Delete {
        /// The address or identifier from `neha space list`.
        space: String,
        /// The exact Space name; a terminal prompts when this is omitted.
        #[arg(long)]
        name: Option<String>,
    },
    /// End the deployment session and forget every saved Space.
    Logout,
}

#[derive(Subcommand)]
pub(super) enum MemberCommand {
    /// Remove a Member from a Space you own or administer.
    Remove {
        /// The Space address or identifier from `neha space list`.
        space: String,
        /// The Member's email or deployment Account identifier.
        member: String,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

pub(super) async fn run(command: SpaceCommand) -> Result<()> {
    match command {
        SpaceCommand::List => list().await,
        SpaceCommand::Create { name, address } => create(&name, address.as_deref()).await,
        SpaceCommand::Use { space } => open(&space).await,
        SpaceCommand::Invite {
            space,
            list,
            revoke,
        } => invite(&space, list, revoke.as_deref()).await,
        SpaceCommand::Members { space } => members(&space).await,
        SpaceCommand::Member { command } => member(command).await,
        SpaceCommand::Accept {
            link_or_token,
            name,
        } => accept(&link_or_token, name.as_deref()).await,
        SpaceCommand::Register {
            link_or_token,
            email,
            name,
            local_name,
            code,
        } => {
            register(
                &link_or_token,
                &email,
                &name,
                local_name.as_deref(),
                code.as_deref(),
            )
            .await
        }
        SpaceCommand::Rename { space, name } => rename(&space, &name).await,
        SpaceCommand::Leave { space, yes } => leave(&space, yes).await,
        SpaceCommand::Delete { space, name } => delete(&space, name.as_deref()).await,
        SpaceCommand::Logout => logout().await,
    }
}

async fn list() -> Result<()> {
    let saved = client::saved_spaces()?;
    let current = client::current_space_id()?;
    match HostCredential::load() {
        Ok(credential) => match host::spaces(&credential).await {
            Ok(spaces) => {
                if spaces.is_empty() && saved.is_empty() {
                    println!("No Spaces yet. Run `neha space create <name>`.");
                    return Ok(());
                }
                println!("{:<40} {:<24} NAME", "SPACE", "ADDRESS");
                for space in &spaces {
                    let selected = current.as_deref() == Some(space.id.as_str());
                    println!(
                        "{} {:<40} {:<24} {}",
                        if selected { "*" } else { " " },
                        space.id,
                        space.address,
                        space.name
                    );
                }
                for (key, credential) in saved {
                    let listed = spaces.iter().any(|space| {
                        space.id == key
                            || credential
                                .address
                                .as_deref()
                                .is_some_and(|address| address == space.address)
                    });
                    if listed {
                        continue;
                    }
                    let selected = current.as_deref() == Some(key.as_str());
                    println!(
                        "{} {:<40} {:<24} {} ({})",
                        if selected { "*" } else { " " },
                        key,
                        "",
                        credential.url,
                        crate::cli::escape_text(&credential.account.display_name)
                    );
                }
            }
            Err(error) if saved.is_empty() => return Err(error),
            Err(error) => {
                eprintln!("warning: the deployment's Spaces could not be listed: {error:#}");
                print_saved_spaces(&saved, current.as_deref());
            }
        },
        Err(error) if saved.is_empty() => return Err(error),
        Err(error) if client::host_path()?.exists() => return Err(error),
        Err(_) => print_saved_spaces(&saved, current.as_deref()),
    }
    Ok(())
}

fn print_saved_spaces(saved: &[(String, client::Credential)], current: Option<&str>) {
    println!("{:<40} {:<24} NAME", "SPACE", "ADDRESS");
    for (key, credential) in saved {
        let selected = current == Some(key.as_str());
        println!(
            "{} {:<40} {:<24} {} ({})",
            if selected { "*" } else { " " },
            key,
            "",
            credential.url,
            crate::cli::escape_text(&credential.account.display_name)
        );
    }
}

async fn create(name: &str, address: Option<&str>) -> Result<()> {
    let credential = HostCredential::load()?;
    let space = host::create(&credential, name, address).await?;
    println!(
        "Created {} at {}.\nOpen it with `neha space use {}`.",
        space.name, space.address, space.address
    );
    Ok(())
}

async fn open(target: &str) -> Result<()> {
    if let Ok(credential) = client::Credential::load_space(target) {
        if credential.space_id.is_none() {
            // Keep the legacy single file aligned with the selected standalone
            // Space so older callers and a later logout see the same sign-in.
            credential.save()?;
        } else {
            credential.save_space()?;
        }
        println!(
            "Now using {} as {}.",
            credential.url,
            crate::cli::escape_text(&credential.account.display_name)
        );
        return Ok(());
    }
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = pick(&spaces, target)?;
    if space.status != "active" {
        bail!("{} is not active yet; try again in a moment", space.address);
    }
    let space_credential = host::space_credential(&credential, space).await?;
    space_credential.save_space()?;
    println!("Now using {} ({}).", space.name, space.address);
    Ok(())
}

async fn invite(target: &str, list: bool, revoke: Option<&str>) -> Result<()> {
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    if list {
        let space = owned_space(&credential, &spaces, target)?;
        let invitations = host::space_invitations(&credential, &space.id).await?;
        let stdout = std::io::stdout();
        let mut output = stdout.lock();
        write_space_invitations(&mut output, &invitations)?;
        return Ok(());
    }
    if let Some(invitation_id) = revoke {
        let space = owned_space(&credential, &spaces, target)?;
        let id: neha::id::Id = invitation_id
            .parse()
            .context("the Space invitation identifier is not valid")?;
        host::revoke_space_invitation(&credential, &space.id, &id.to_string())
            .await
            .map_err(|error| match error.downcast_ref::<host::HostRefusal>() {
                Some(refusal) if refusal.is_not_found() => anyhow::anyhow!(
                    "no Space invitation with identifier {} belongs to {}; run `neha space invite {} --list`",
                    crate::cli::escape_text(invitation_id),
                    crate::cli::escape_text(&space.name),
                    crate::cli::escape_text(&space.address)
                ),
                Some(refusal) if refusal.is_space_invitation_not_pending() => {
                    anyhow::anyhow!(
                        "Space invitation {} is no longer pending; run `neha space invite {} --list` for its current state",
                        crate::cli::escape_text(invitation_id),
                        crate::cli::escape_text(&space.address)
                    )
                }
                _ => error,
            })?;
        println!(
            "Revoked Space invitation {id} from {} ({}).",
            crate::cli::escape_text(&space.name),
            crate::cli::escape_text(&space.address)
        );
        return Ok(());
    }
    let space = pick(&spaces, target)?;
    let url = host::create_space_invitation(&credential, &space.id).await?;
    println!("Space invitation: {url}");
    println!(
        "The Space invitation link admits one deployment Account to {} as a Member and is shown only once.",
        crate::cli::escape_text(&space.name)
    );
    Ok(())
}

fn write_space_invitations(
    output: &mut impl Write,
    invitations: &[HostSpaceInvitation],
) -> Result<()> {
    if invitations.is_empty() {
        writeln!(output, "No Space invitations yet.")?;
        return Ok(());
    }
    writeln!(
        output,
        "{:<40} {:<9} {:<27} {:<27} {:<40} {:<27} {:<27}",
        "ID", "STATUS", "CREATED", "EXPIRES", "CREATED BY", "USED", "REVOKED"
    )?;
    for invitation in invitations {
        let used = invitation.used_at.map(instant).unwrap_or_default();
        let revoked = invitation.revoked_at.map(instant).unwrap_or_default();
        writeln!(
            output,
            "{:<40} {:<9} {:<27} {:<27} {:<40} {:<27} {:<27}",
            crate::cli::escape_text(&invitation.id),
            crate::cli::escape_text(&invitation.status),
            instant(invitation.created_at),
            instant(invitation.expires_at),
            crate::cli::escape_text(&invitation.created_by),
            used,
            revoked
        )?;
    }
    Ok(())
}

fn instant(microseconds: i64) -> String {
    Timestamp::from_microseconds(microseconds)
        .map_or_else(|| "unknown".to_owned(), |at| at.to_string())
}

async fn members(target: &str) -> Result<()> {
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = owned_space(&credential, &spaces, target)?;
    let members = host::space_members(&credential, &space.id).await?;
    println!(
        "{:<40} {:<30} {:<24} {:<9} {:<5}",
        "ACCOUNT", "IDENTIFIER", "DISPLAY", "ROLE", "OWNER"
    );
    for member in members {
        println!(
            "{:<40} {:<30} {:<24} {:<9} {:<5}",
            crate::cli::escape_text(&member.account_id),
            crate::cli::escape_text(member.identifier()),
            crate::cli::escape_text(&member.display_name),
            crate::cli::escape_text(&member.role),
            if member.account_id == space.owner_account_id {
                "yes"
            } else {
                ""
            }
        );
    }
    Ok(())
}

async fn member(command: MemberCommand) -> Result<()> {
    let MemberCommand::Remove { space, member, yes } = command;
    if !yes && !std::io::stdin().is_terminal() {
        bail!(
            "Member removal is not confirmed: stdin is not a terminal; pass --yes to remove without a prompt"
        );
    }
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = owned_space(&credential, &spaces, &space)?;
    let members = host::space_members(&credential, &space.id).await?;
    let member = pick_member(&members, &member)?;
    if member.account_id == space.owner_account_id {
        bail!("the Space Owner cannot be removed");
    }
    let impact = host::remove_impact(&credential, &space.id, &member.account_id)
        .await
        .ok();
    {
        let stdout = std::io::stdout();
        let mut output = stdout.lock();
        match impact {
            Some(impact) => write_departure_impact(&mut output, &impact)?,
            None => writeln!(
                output,
                "Departure impact is unavailable; the affected resource counts are unknown."
            )?,
        }
        if !yes {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            confirm_space_member_remove(space, member, &mut input, &mut output)?;
        }
    }
    let cleanup_pending =
        host::remove_space_member(&credential, &space.id, &member.account_id).await?;
    println!(
        "Removed {} ({}) from {} ({}).",
        crate::cli::escape_text(&member.display_name),
        crate::cli::escape_text(member.identifier()),
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
    );
    println!(
        "Their access and sessions in this Space have ended; their Account and other Spaces are unchanged."
    );
    if cleanup_pending {
        println!("成员已移除，清理将在后台完成");
        return Ok(());
    }
    println!(
        "Their Bots, Automations, Vault entries, personal MCP credentials, and Computers were cleaned up."
    );
    println!("Groups chose in-Group successors.");
    println!("Shared Pages moved to the Space Owner as read-only; private Pages were deleted.");
    println!("Returning to this Space requires a new Space invitation.");
    Ok(())
}

/// Rejects a Space the signed-in Account does not own before reading its roster.
fn owned_space<'a>(
    credential: &HostCredential,
    spaces: &'a [HostSpace],
    target: &str,
) -> Result<&'a HostSpace> {
    let space = pick(spaces, target)?;
    let role = space.role.as_deref();
    let manages = role.is_some_and(|role| matches!(role, "owner" | "admin"))
        || (role.is_none() && space.owner_account_id == credential.account.id);
    if !manages {
        bail!(
            "only the Space Owner or an Admin can manage Members or Space invitations in {} ({}); this Account is neither",
            crate::cli::escape_text(&space.name),
            crate::cli::escape_text(&space.address)
        );
    }
    Ok(space)
}

/// Resolves an explicit Account identifier before a case-insensitive sign-in name.
fn pick_member<'a>(members: &'a [HostSpaceMember], target: &str) -> Result<&'a HostSpaceMember> {
    let target = target.trim();
    if target.is_empty() {
        bail!("the Member email or Account identifier is empty");
    }
    if let Some(member) = members.iter().find(|member| member.account_id == target) {
        return Ok(member);
    }
    let matching: Vec<_> = members
        .iter()
        .filter(|member| member.identifier().eq_ignore_ascii_case(target))
        .collect();
    match matching.as_slice() {
        [member] => Ok(member),
        [] => bail!(
            "no Member with email or Account identifier {}; run `neha space members` to choose one",
            crate::cli::escape_text(target)
        ),
        _ => bail!(
            "more than one Member uses the identifier {}; use an Account identifier",
            crate::cli::escape_text(target)
        ),
    }
}

/// Prints what removal disposes of and accepts only the Member's exact identifier.
fn confirm_space_member_remove(
    space: &HostSpace,
    member: &HostSpaceMember,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Remove {} ({}) from {} ({})?",
        crate::cli::escape_text(&member.display_name),
        crate::cli::escape_text(member.identifier()),
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
    )?;
    writeln!(
        output,
        "Their access and sessions in this Space end immediately. Their Bots, Automations, Vault entries, personal MCP credentials, and Computers are cleaned up; Groups choose successors."
    )?;
    writeln!(
        output,
        "Shared Pages move to the Space Owner as read-only; private Pages are deleted. Their Account and other Spaces are unchanged. This cannot be undone; they need a new Space invitation to return."
    )?;
    write!(output, "Type the Member's identifier to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Member removal is not confirmed: no identifier was entered");
    }
    let answer = answer.strip_suffix('\n').unwrap_or(&answer);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    if answer != member.identifier() {
        bail!(
            "Member removal is not confirmed: type the exact identifier {}",
            crate::cli::escape_text(member.identifier())
        );
    }
    Ok(())
}

async fn accept(link_or_token: &str, name: Option<&str>) -> Result<()> {
    let name = local_display_name(name)?;
    let credential = HostCredential::load()?;
    let token = invitation_token(link_or_token, &credential.url)?;
    let invitation = host::lookup_space_invitation(&credential, &token).await?;
    println!(
        "Space: {} ({})",
        crate::cli::escape_text(&invitation.space_name),
        crate::cli::escape_text(&invitation.space_address)
    );
    println!("Inviter: {}", crate::cli::escape_text(&invitation.inviter));
    println!("Role: {}", crate::cli::escape_text(&invitation.role));
    let _url = host::accept_space_invitation(&credential, &token, name.as_deref())
        .await
        .map_err(|error| match error.downcast_ref::<host::HostRefusal>() {
            Some(refusal) if refusal.is_space_name_taken() => {
                anyhow::anyhow!("this Space already has a Member with that name; retry with --name")
            }
            _ => error,
        })?;
    println!(
        "Accepted. Open {} and choose Open for {} in Your Spaces.",
        credential.url.trim_end_matches('/'),
        crate::cli::escape_text(&invitation.space_name)
    );
    Ok(())
}

async fn register(
    link_or_token: &str,
    email: &str,
    name: &str,
    local_name: Option<&str>,
    code: Option<&str>,
) -> Result<()> {
    let name = display_name(name)?;
    let email = email.trim().to_owned();
    let local_name = local_display_name(local_name)?;
    let code = explicit_space_code(code)?;
    let (url, token) = registration_target(link_or_token)?;
    let code = if code.is_some() {
        code
    } else {
        let verification_required = host::verify_space_invitation(&url, &token, &email)
            .await
            .map_err(|error| account_exists_error(error, &email, &url))?;
        if verification_required {
            println!(
                "Sent a verification code to {}.",
                crate::cli::escape_text(&email)
            );
            Some(read_space_code(None)?)
        } else {
            None
        }
    };
    let password = read_registration_password()?;
    let (account, credential, name_taken) = host::register_space_invitation(
        &url,
        &token,
        &email,
        &name,
        &password,
        code.as_deref(),
        local_name.as_deref(),
    )
    .await
    .map_err(|error| registration_error(error, &email, &url))?;

    println!(
        "Registered {} ({}).",
        crate::cli::escape_text(&account.display_name),
        crate::cli::escape_text(account.identifier())
    );
    if let Some(credential) = credential {
        // The new root Session cannot use Space sessions from the previous
        // Account, but standalone pairings keep their own Space tokens.
        client::forget_deployment_spaces()?;
        credential.save()?;
        println!(
            "Signed in to {} as {}.",
            credential.url,
            crate::cli::escape_text(&credential.account.display_name)
        );
    } else {
        println!(
            "The deployment did not save a sign-in cookie; sign in with `neha login --email {} --server {}`.",
            crate::cli::escape_text(account.identifier()),
            url
        );
    }
    if name_taken {
        println!(
            "The Account was created, but the Space already has a Member with that display name."
        );
        println!(
            "Choose another local name by running `neha space accept <space-invitation> --name <another-name>`."
        );
        return Ok(());
    }
    println!(
        "Open {} and choose Open for the invited Space in Your Spaces.",
        url.trim_end_matches('/')
    );
    Ok(())
}

/// Validates and trims the optional display name before any request is sent.
fn local_display_name(name: Option<&str>) -> Result<Option<String>> {
    name.map(display_name).transpose()
}

/// The display-name rule shared by the Account and its local Space Member.
fn display_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        bail!("a display name is 1 to 64 characters");
    }
    Ok(name.to_owned())
}

/// Checks an explicitly supplied email code before a request can send mail.
fn explicit_space_code(code: Option<&str>) -> Result<Option<String>> {
    let code = match code {
        Some(code) => Some(code.to_owned()),
        None => std::env::var("NEHA_SPACE_CODE")
            .ok()
            .filter(|code| !code.trim().is_empty()),
    };
    code.map(|code| {
        let code = code.trim();
        validate_space_code(code)?;
        Ok(code.to_owned())
    })
    .transpose()
}

/// Reads the six-digit code from the argument, environment, or a hidden prompt.
fn read_space_code(explicit: Option<&str>) -> Result<String> {
    let code = match explicit {
        Some(code) => code.to_owned(),
        None => {
            read_registration_input("Space invitation code: ", "NEHA_SPACE_CODE", "email code")?
        }
    };
    let code = code.trim();
    validate_space_code(code)?;
    Ok(code.to_owned())
}

/// Checks the emailed code's shape without consuming it.
fn validate_space_code(code: &str) -> Result<()> {
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("the email code must be six digits");
    }
    Ok(())
}

/// Reads and confirms a new password, hiding both terminal prompts.
fn read_registration_password() -> Result<String> {
    let password = read_registration_input("Password: ", "NEHA_NEW_PASSWORD", "password")?;
    let again = read_registration_input("Password again: ", "NEHA_NEW_PASSWORD", "password")?;
    if password != again {
        bail!("the new passwords do not match");
    }
    if password.len() < neha_space::identity::MIN_PASSWORD_BYTES {
        bail!("a password is at least 8 characters");
    }
    Ok(password)
}

/// Reads a registration secret from the environment or a hidden terminal;
/// scripts may provide the same lines through a pipe.
fn read_registration_input(prompt: &str, variable: &str, purpose: &str) -> Result<String> {
    if let Ok(value) = std::env::var(variable)
        && !value.is_empty()
    {
        return Ok(value);
    }
    if std::io::stdin().is_terminal() {
        return rpassword::prompt_password(prompt)
            .with_context(|| format!("cannot read the {purpose} input"));
    }
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        bail!("no {purpose} input was provided");
    }
    Ok(line
        .strip_suffix('\n')
        .unwrap_or(&line)
        .trim_end_matches('\r')
        .to_owned())
}

/// Explains the one registration conflict that means the email already has an
/// Account; every other server refusal keeps its original diagnostic.
fn account_exists_error(error: anyhow::Error, email: &str, url: &str) -> anyhow::Error {
    if error
        .downcast_ref::<host::HostRefusal>()
        .is_some_and(|refusal| refusal.is_account_exists())
    {
        anyhow::anyhow!(
            "an Account already uses {}; run `neha space accept` with this Space invitation, or sign in with `neha login --email {} --server {}` first",
            crate::cli::escape_text(email),
            crate::cli::escape_text(email),
            url
        )
    } else {
        error
    }
}

/// Explains a committed Account whose local Space Member still needs creating.
fn registration_error(error: anyhow::Error, email: &str, url: &str) -> anyhow::Error {
    match error.downcast_ref::<host::HostRefusal>() {
        Some(refusal) if refusal.is_account_exists() => account_exists_error(error, email, url),
        Some(refusal) if refusal.is_space_name_taken() => anyhow::anyhow!(
            "this Space already has a Member with that display name. The Account was created, but its local Space Member was not. Retrying with --local-name will now report account_exists; sign in with `neha login --email {} --server {}`, then choose Open for the invited Space in Your Spaces to finish joining",
            crate::cli::escape_text(email),
            url
        ),
        _ => error,
    }
}

/// Resolves the deployment and token for registration. A link carries its own
/// root, so a new Account needs no saved credential; a raw token uses the saved
/// deployment just as `space accept` does.
fn registration_target(link_or_token: &str) -> Result<(String, String)> {
    if !link_or_token.contains('#') && !link_or_token.contains("://") {
        let credential = HostCredential::load().context(
            "a raw Space invitation token needs a saved deployment; pass the Space invitation link instead",
        )?;
        let token = invitation_token(link_or_token, &credential.url)?;
        return Ok((credential.url, token));
    }
    let (url, token) = invitation_link(link_or_token)?;
    let deployment =
        crate::computer::normalized_any_space_url(&url.origin().ascii_serialization())?;
    Ok((deployment, token))
}

/// Parses the public shape of a Space invitation link.
fn invitation_link(link: &str) -> Result<(reqwest::Url, String)> {
    let url = reqwest::Url::parse(link).context("the Space invitation link is not a URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("the Space invitation link must start with http:// or https://");
    }
    if url.path() != "/space-invite" || url.query().is_some() || has_userinfo(link) {
        bail!("the link is not a Space invitation link");
    }
    let token = url
        .fragment()
        .filter(|token| !token.is_empty())
        .context("the Space invitation link has no token")?
        .to_owned();
    Ok((url, token))
}

async fn rename(target: &str, name: &str) -> Result<()> {
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = pick(&spaces, target)?;
    host::rename(&credential, &space.id, name).await?;
    println!("Renamed {} to {}.", space.address, name.trim());
    Ok(())
}

async fn leave(target: &str, yes: bool) -> Result<()> {
    let interactive = std::io::stdin().is_terminal();
    if !yes && !interactive {
        bail!(
            "Space leaving is not confirmed: stdin is not a terminal; pass --yes to leave without a prompt"
        );
    }
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = pick(&spaces, target)?;
    if space.owner_account_id == credential.account.id {
        bail!(
            "the Space Owner cannot leave {} ({})",
            crate::cli::escape_text(&space.name),
            crate::cli::escape_text(&space.address)
        );
    }
    let impact = host::leave_impact(&credential, &space.id).await.ok();
    {
        let stdout = std::io::stdout();
        let mut output = stdout.lock();
        match impact {
            Some(impact) => write_departure_impact(&mut output, &impact)?,
            None => writeln!(
                output,
                "Departure impact is unavailable; the affected resource counts are unknown."
            )?,
        }
        if !yes {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            confirm_space_leave(space, &mut input, &mut output)?;
        }
    }
    let cleanup_pending = host::leave_space(&credential, &space.id).await?;
    host::forget_space_credential(&space.id)?;
    println!(
        "Left {} ({}).",
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
    );
    println!("Your access and sessions in that Space have ended; your other Spaces are unchanged.");
    if cleanup_pending {
        println!("已离开，后台清理");
        return Ok(());
    }
    println!(
        "Your Bots, Automations, Vault entries, personal MCP credentials, and Computers were cleaned up."
    );
    println!("Groups chose in-Group successors.");
    println!("Shared Pages moved to the Space Owner as read-only; private Pages were deleted.");
    println!("Returning requires a new Space invitation.");
    println!("This machine no longer keeps a credential for that Space.");
    Ok(())
}

/// Prints only aggregate counts; departure previews never carry resource names.
fn write_departure_impact(output: &mut impl Write, impact: &host::DepartureImpact) -> Result<()> {
    writeln!(output, "Departure impact:")?;
    write_departure_count(output, impact.owned_bots, "Owned Bot", "Owned Bots")?;
    write_departure_count(
        output,
        impact.shared_bots,
        "Shared Bot other Members use",
        "Shared Bots other Members use",
    )?;
    write_departure_count(
        output,
        impact.affected_other_automation,
        "Other Member's Automation affected",
        "Other Members' Automations affected",
    )?;
    write_departure_count(
        output,
        impact.shared_pages_to_archive,
        "Shared Page to archive as read-only",
        "Shared Pages to archive as read-only",
    )?;
    write_departure_count(
        output,
        impact.private_pages_deleted,
        "Private Page to delete",
        "Private Pages to delete",
    )?;
    write_departure_count(
        output,
        impact.groups_needing_successor,
        "Group needing an in-Group successor",
        "Groups needing an in-Group successor",
    )?;
    Ok(())
}

fn write_departure_count(
    output: &mut impl Write,
    count: usize,
    singular: &str,
    plural: &str,
) -> Result<()> {
    writeln!(
        output,
        "  {}: {count}",
        if count == 1 { singular } else { plural }
    )?;
    Ok(())
}

/// Prints what leaving removes and accepts only an explicit confirmation.
fn confirm_space_leave(
    space: &HostSpace,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Leave {} ({})?",
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
    )?;
    writeln!(
        output,
        "Your access and sessions end immediately. Your Bots, Automations, Vault entries, personal MCP credentials, and Computers are cleaned up; Groups choose successors."
    )?;
    writeln!(
        output,
        "Shared Pages move to the Space Owner as read-only; private Pages are deleted. Returning requires a new Space invitation."
    )?;
    write!(output, "Type the Space name or yes to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Space leaving is not confirmed: no answer was entered");
    }
    let answer = answer.strip_suffix('\n').unwrap_or(&answer);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    if answer != space.name && !answer.eq_ignore_ascii_case("yes") {
        bail!("Space leaving is not confirmed: answer yes or type the exact Space name");
    }
    Ok(())
}

async fn delete(target: &str, name: Option<&str>) -> Result<()> {
    if name.is_none() && !std::io::stdin().is_terminal() {
        bail!(
            "Space deletion is not confirmed: stdin is not a terminal; pass --name <space-name> to delete without a prompt"
        );
    }
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = pick(&spaces, target)?;
    if space.owner_account_id != credential.account.id {
        bail!(
            "only the Owner can delete {} ({}); this Account is not its Owner",
            crate::cli::escape_text(&space.name),
            crate::cli::escape_text(&space.address)
        );
    }
    match name {
        Some(name) => confirm_space_name(name, space)?,
        None => {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let stdout = std::io::stdout();
            let mut output = stdout.lock();
            confirm_space_delete(space, &mut input, &mut output)?;
        }
    }
    host::delete_space(&credential, &space.id, &space.name).await?;
    println!(
        "Deleted {} ({}).",
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
    );
    println!("Its Space quota was released.");
    println!("Its data will be permanently removed after 7 days.");
    println!(
        "Its address {} is permanently sealed and cannot be reused.",
        crate::cli::escape_text(&space.address)
    );
    Ok(())
}

/// Prints what deletion removes and asks for the exact Space name.
fn confirm_space_delete(
    space: &HostSpace,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Delete {} ({})?",
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
    )?;
    writeln!(
        output,
        "Its quota is released immediately, its data is permanently removed after 7 days, and its address stays sealed."
    )?;
    write!(output, "Type the Space name to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Space deletion is not confirmed: no Space name was entered");
    }
    let answer = answer.strip_suffix('\n').unwrap_or(&answer);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    confirm_space_name(answer, space)
}

/// Accepts only the Space's exact name as confirmation.
fn confirm_space_name(name: &str, space: &HostSpace) -> Result<()> {
    if name != space.name {
        bail!(
            "the name {} does not exactly match {}; the Space was not deleted",
            crate::cli::escape_text(name),
            crate::cli::escape_text(&space.name)
        );
    }
    Ok(())
}

async fn logout() -> Result<()> {
    let credential = HostCredential::load()?;
    host::logout(&credential).await?;
    HostCredential::forget()?;
    client::forget_all_spaces()?;
    println!("Signed out of {}.", credential.url);
    Ok(())
}

fn pick<'a>(spaces: &'a [HostSpace], target: &str) -> Result<&'a HostSpace> {
    if let Some(space) = spaces.iter().find(|space| space.id == target) {
        return Ok(space);
    }
    if let Some(space) = spaces.iter().find(|space| space.address == target) {
        return Ok(space);
    }
    let named: Vec<_> = spaces.iter().filter(|space| space.name == target).collect();
    match named.as_slice() {
        [space] => return Ok(space),
        [] => {}
        _ => bail!("more than one Space is named {target}; use its address"),
    }
    let names = spaces
        .iter()
        .map(|space| space.address.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    bail!("no Space named {target}; choose one of: {names}")
}

/// Reads the bearer token from a raw token or a Space invitation URL.
fn invitation_token(link_or_token: &str, deployment: &str) -> Result<String> {
    if !link_or_token.contains('#') && !link_or_token.contains("://") {
        let token = link_or_token.trim();
        if token.is_empty() {
            bail!("the Space invitation token is empty");
        }
        return Ok(token.to_owned());
    }

    let (url, token) = invitation_link(link_or_token)?;
    let expected =
        reqwest::Url::parse(deployment).context("the saved deployment URL is not valid")?;
    if url.origin() != expected.origin() {
        bail!("the Space invitation belongs to another deployment");
    }
    Ok(token)
}

/// Detects userinfo before URL normalization can discard an empty one.
fn has_userinfo(link: &str) -> bool {
    link.split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .is_some_and(|authority| authority.contains('@'))
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{
        HostSpace, HostSpaceInvitation, HostSpaceMember, MemberCommand, SpaceCommand,
        confirm_space_delete, confirm_space_leave, confirm_space_member_remove, invitation_token,
        pick_member, write_departure_impact, write_space_invitations,
    };
    use crate::cli::{Cli, Top};
    use crate::host::DepartureImpact;

    #[test]
    fn space_delete_parses_an_optional_name_confirmation() {
        let command = Cli::try_parse_from(["neha", "space", "delete", "work", "--name", "Work"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Delete { space, name }
            } if space == "work" && name.as_deref() == Some("Work")
        ));

        let command = Cli::try_parse_from(["neha", "space", "delete", "work"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Delete { space, name }
            } if space == "work" && name.is_none()
        ));
    }

    #[test]
    fn interactive_space_delete_requires_the_exact_name() {
        let space = HostSpace {
            id: "space-id".to_owned(),
            address: "work".to_owned(),
            name: "Work".to_owned(),
            owner_account_id: "owner-account".to_owned(),
            status: "active".to_owned(),
            role: None,
        };
        let mut output = Vec::new();
        confirm_space_delete(&space, &mut "Work\r\n".as_bytes(), &mut output).unwrap();
        let prompted = String::from_utf8(output).unwrap();
        assert!(
            prompted.contains("Type the Space name to confirm"),
            "{prompted}"
        );
        assert!(prompted.contains("7 days"), "{prompted}");
        assert!(prompted.contains("address stays sealed"), "{prompted}");

        for answer in ["work\n", " Work \n", "yes\n", ""] {
            assert!(
                confirm_space_delete(&space, &mut answer.as_bytes(), &mut Vec::new()).is_err(),
                "{answer:?} must not confirm deletion"
            );
        }
    }

    #[test]
    fn interactive_space_leave_requires_an_explicit_answer() {
        let space = HostSpace {
            id: "space-id".to_owned(),
            address: "work".to_owned(),
            name: "Work".to_owned(),
            owner_account_id: "owner-account".to_owned(),
            status: "active".to_owned(),
            role: None,
        };
        for answer in ["Work\n", "yes\n", "YES\r\n"] {
            let mut output = Vec::new();
            confirm_space_leave(&space, &mut answer.as_bytes(), &mut output).unwrap();
            let prompted = String::from_utf8(output).unwrap();
            assert!(
                prompted.contains("Type the Space name or yes to confirm"),
                "{prompted}"
            );
            assert!(prompted.contains("Shared Pages"), "{prompted}");
            assert!(prompted.contains("new Space invitation"), "{prompted}");
        }
        for answer in ["work\n", " Work \n", "no\n", "\n", ""] {
            assert!(
                confirm_space_leave(&space, &mut answer.as_bytes(), &mut Vec::new()).is_err(),
                "{answer:?} must not confirm leaving"
            );
        }
    }

    #[test]
    fn departure_impact_output_covers_every_count_with_singular_plural_and_zero() {
        let impact = DepartureImpact {
            owned_bots: 1,
            shared_bots: 2,
            affected_other_automation: 0,
            shared_pages_to_archive: 1,
            private_pages_deleted: 3,
            groups_needing_successor: 1,
        };
        let mut output = Vec::new();
        write_departure_impact(&mut output, &impact).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "Departure impact:\n",
                "  Owned Bot: 1\n",
                "  Shared Bots other Members use: 2\n",
                "  Other Members' Automations affected: 0\n",
                "  Shared Page to archive as read-only: 1\n",
                "  Private Pages to delete: 3\n",
                "  Group needing an in-Group successor: 1\n",
            )
        );
    }

    #[test]
    fn departure_impact_output_uses_plural_labels_for_every_zero_count() {
        let mut output = Vec::new();
        write_departure_impact(&mut output, &DepartureImpact::default()).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "Departure impact:\n",
                "  Owned Bots: 0\n",
                "  Shared Bots other Members use: 0\n",
                "  Other Members' Automations affected: 0\n",
                "  Shared Pages to archive as read-only: 0\n",
                "  Private Pages to delete: 0\n",
                "  Groups needing an in-Group successor: 0\n",
            )
        );
    }

    #[test]
    fn space_member_commands_parse() {
        let command = Cli::try_parse_from(["neha", "space", "members", "work"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Members { space }
            } if space == "work"
        ));

        let command = Cli::try_parse_from([
            "neha",
            "space",
            "member",
            "remove",
            "work",
            "member@example.com",
            "--yes",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Member {
                    command: MemberCommand::Remove { space, member, yes }
                }
            } if space == "work" && member == "member@example.com" && yes
        ));
    }

    #[test]
    fn space_invite_list_revoke_and_create_parse_without_ambiguity() {
        let command = Cli::try_parse_from(["neha", "space", "invite", "work", "--list"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Invite { space, list: true, revoke: None }
            } if space == "work"
        ));

        let command = Cli::try_parse_from([
            "neha",
            "space",
            "invite",
            "work",
            "--revoke",
            "invitation-id",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Invite { space, list: false, revoke: Some(id) }
            } if space == "work" && id == "invitation-id"
        ));

        let command = Cli::try_parse_from(["neha", "space", "invite", "work"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Invite { space, list: false, revoke: None }
            } if space == "work"
        ));
        assert!(
            Cli::try_parse_from([
                "neha", "space", "invite", "work", "--list", "--revoke", "id"
            ])
            .is_err()
        );
    }

    #[test]
    fn space_invitation_output_lists_metadata_and_never_a_token() {
        let invitations = ["pending", "used", "expired", "revoked"]
            .into_iter()
            .enumerate()
            .map(|(index, status)| HostSpaceInvitation {
                id: format!("invitation-{index}"),
                created_by: "owner-account".to_owned(),
                created_at: 1_700_000_000_000_000 + index as i64,
                expires_at: 1_700_000_900_000_000 + index as i64,
                used_at: (status == "used").then_some(1_700_000_001_000_000),
                revoked_at: (status == "revoked").then_some(1_700_000_002_000_000),
                status: status.to_owned(),
            })
            .collect::<Vec<_>>();
        let mut output = Vec::new();
        write_space_invitations(&mut output, &invitations).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("ID"));
        assert!(output.contains("STATUS"));
        for (index, status) in ["pending", "used", "expired", "revoked"].iter().enumerate() {
            assert!(output.contains(&format!("invitation-{index}")), "{output}");
            assert!(output.contains(status), "{output}");
        }
        assert!(!output.contains("token"), "{output}");
        assert!(!output.contains("secret"), "{output}");
    }

    #[test]
    fn a_member_target_resolves_an_account_id_before_a_case_insensitive_email() {
        let members = vec![
            HostSpaceMember {
                account_id: "owner-account".to_owned(),
                email: Some("owner@example.com".to_owned()),
                username: None,
                display_name: "Owner".to_owned(),
                role: "owner".to_owned(),
            },
            HostSpaceMember {
                account_id: "member-account".to_owned(),
                email: Some("member@example.com".to_owned()),
                username: None,
                display_name: "Member".to_owned(),
                role: "member".to_owned(),
            },
        ];
        assert_eq!(
            pick_member(&members, " member-account ")
                .unwrap()
                .account_id,
            "member-account"
        );
        assert_eq!(
            pick_member(&members, " MEMBER@EXAMPLE.COM ")
                .unwrap()
                .account_id,
            "member-account"
        );
        for target in ["missing@example.com", "missing-account", "   "] {
            assert!(pick_member(&members, target).is_err(), "{target:?}");
        }
    }

    #[test]
    fn member_removal_requires_the_exact_email_and_explains_the_resources() {
        let space = HostSpace {
            id: "space-id".to_owned(),
            address: "work".to_owned(),
            name: "Work".to_owned(),
            owner_account_id: "owner-account".to_owned(),
            status: "active".to_owned(),
            role: None,
        };
        let member = HostSpaceMember {
            account_id: "member-account".to_owned(),
            email: Some("member@example.com".to_owned()),
            username: None,
            display_name: "Member".to_owned(),
            role: "member".to_owned(),
        };
        let mut output = Vec::new();
        confirm_space_member_remove(
            &space,
            &member,
            &mut "member@example.com\r\n".as_bytes(),
            &mut output,
        )
        .unwrap();
        let prompted = String::from_utf8(output).unwrap();
        assert!(
            prompted.contains("Remove Member (member@example.com) from Work (work)?"),
            "{prompted}"
        );
        assert!(
            prompted.contains("Type the Member's identifier to confirm"),
            "{prompted}"
        );
        assert!(
            prompted.contains("access and sessions in this Space end immediately"),
            "{prompted}"
        );
        assert!(
            prompted.contains("other Spaces are unchanged"),
            "{prompted}"
        );

        for answer in [
            "MEMBER@example.com\n",
            " member@example.com \n",
            "yes\n",
            "\n",
            "",
        ] {
            assert!(
                confirm_space_member_remove(
                    &space,
                    &member,
                    &mut answer.as_bytes(),
                    &mut Vec::new(),
                )
                .is_err(),
                "{answer:?} must not confirm removal"
            );
        }
    }

    #[test]
    fn space_invitation_commands_parse() {
        let command = Cli::try_parse_from(["neha", "space", "invite", "work"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Invite {
                    space,
                    list: false,
                    revoke: None
                }
            } if space == "work"
        ));

        let command = Cli::try_parse_from(["neha", "space", "accept", "one-time-token"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Accept { link_or_token, name }
            } if link_or_token == "one-time-token" && name.is_none()
        ));

        let command =
            Cli::try_parse_from(["neha", "space", "accept", "one-time-token", "--name", "Ada"])
                .unwrap()
                .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Accept { link_or_token, name }
            } if link_or_token == "one-time-token" && name.as_deref() == Some("Ada")
        ));

        let command = Cli::try_parse_from([
            "neha",
            "space",
            "register",
            "one-time-token",
            "--email",
            "ada@example.com",
            "--name",
            "Ada",
            "--local-name",
            "Space Ada",
            "--code",
            "012345",
        ])
        .unwrap()
        .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Register {
                    link_or_token,
                    email,
                    name,
                    local_name,
                    code,
                }
            } if link_or_token == "one-time-token"
                && email == "ada@example.com"
                && name == "Ada"
                && local_name.as_deref() == Some("Space Ada")
                && code.as_deref() == Some("012345")
        ));
    }

    #[test]
    fn a_space_invitation_token_comes_from_a_scoped_link_or_the_token_itself() {
        assert_eq!(
            invitation_token(" raw-token ", "https://neha.example").unwrap(),
            "raw-token"
        );
        assert_eq!(
            invitation_token(
                "https://neha.example/space-invite#one-time-token",
                "https://neha.example"
            )
            .unwrap(),
            "one-time-token"
        );
        for link in [
            "https://neha.example/space-invite",
            "https://neha.example/space-invite#",
            "https://neha.example/space-invite?token=one-time-token#one-time-token",
            "https://user@neha.example/space-invite#one-time-token",
            "https://@neha.example/space-invite#one-time-token",
            "https://neha.example/invite#one-time-token",
            "ftp://neha.example/space-invite#one-time-token",
        ] {
            assert!(
                invitation_token(link, "https://neha.example").is_err(),
                "{link}"
            );
        }
        assert!(
            invitation_token(
                "https://other.example/space-invite#one-time-token",
                "https://neha.example"
            )
            .is_err()
        );
        assert!(invitation_token("  ", "https://neha.example").is_err());
    }
}
