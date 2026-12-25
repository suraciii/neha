//! The `neha computer ssh` command family.
//!
//! An SSH Computer is reached without an agent on the host. Adding one pins
//! the host key before a credential leaves this machine, so every command
//! that sends a credential runs in two steps: read the host key, then use it.

use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use neha::id::Id;
use neha::record::{ComputerSharing, SshComputerConfig};
use neha::surface::{
    CommandCall, ComputerSshCreate, ComputerSshProbe, ComputerSshUpdate, SshAuthInput,
};
use neha_record::state::ComputerView;
use neha_space::commands::responses::SshProbeResult;

use crate::cli::account::read_secret_input;
use crate::cli::escape_text;
use crate::cli::resolve::confirm_destructive;
use crate::client;
use crate::client::Credential;

/// The port an SSH host is reached on when the target names none.
const DEFAULT_PORT: u16 = 22;
/// How often the CLI asks the Space how an upgrade is doing.
const UPGRADE_POLL: Duration = Duration::from_secs(1);
/// How long the CLI waits for one upgrade job to answer.
const UPGRADE_WAIT: Duration = Duration::from_secs(330);
/// The steps an upgrade reports, in order, with what each one does.
const UPGRADE_STEPS: [(&str, &str); 5] = [
    (
        "probe",
        "Check that the server runs Linux on x86_64 or aarch64 and read its home directory.",
    ),
    (
        "download",
        "Download the release archive for this Space's version, verify its SHA-256, and extract it.",
    ),
    (
        "install",
        "Install the binary to ~/.local/bin/neha without root.",
    ),
    (
        "pair",
        "Pair the server with this Space and install its user service.",
    ),
    ("wait", "Wait for the new Local Computer to come online."),
];

/// The `neha computer ssh` commands.
#[derive(Subcommand)]
pub(in crate::cli) enum SshCommand {
    /// Check an SSH host's key, then its sign-in.
    ///
    /// Without a credential it prints the host key fingerprint and the
    /// sign-in methods the host offers. With a credential it prints the
    /// fingerprint first: pass --fingerprint to trust it, or answer the
    /// terminal prompt. It then reports the sign-in, SFTP, and default
    /// directory.
    Probe(ProbeArgs),
    /// Add an SSH Computer at a host.
    ///
    /// The command prints the host key fingerprint and asks you to trust it
    /// before it sends a credential. Pass --fingerprint to skip the prompt.
    Add(AddArgs),
    /// Change one of your SSH Computers.
    ///
    /// Each option changes its field and leaves the rest as recorded. A new
    /// host or port also needs --fingerprint, because the new host key must
    /// be confirmed.
    Update(UpdateArgs),
    /// Upgrade an SSH Computer to a Local Computer.
    ///
    /// The Space checks the server runs Linux on x86_64 or aarch64, downloads
    /// and verifies the Neha release for this Space's version, installs it to
    /// ~/.local/bin/neha, pairs the server with a one-time pairing token, and
    /// installs its user service. The original SSH Computer is kept.
    Upgrade(UpgradeArgs),
}

/// The arguments of `neha computer ssh probe`.
#[derive(Args)]
pub(in crate::cli) struct ProbeArgs {
    /// The host to check, as user@host or user@host:port; bracket an IPv6
    /// address, as in user@[::1]:2222.
    #[arg(
        value_name = "TARGET",
        required_unless_present = "computer",
        conflicts_with = "computer"
    )]
    target: Option<String>,
    /// Re-test one of your SSH Computers with its stored key and fingerprint.
    #[arg(
        long,
        value_name = "COMPUTER",
        conflicts_with_all = ["key_file", "password_file", "fingerprint"]
    )]
    computer: Option<Id>,
    #[command(flatten)]
    credential: CredentialArgs,
    /// The host key fingerprint you verified with the host, as SHA256:...
    #[arg(long, value_name = "SHA256:...")]
    fingerprint: Option<String>,
}

/// The arguments of `neha computer ssh add`.
#[derive(Args)]
pub(in crate::cli) struct AddArgs {
    /// The host to add, as user@host or user@host:port; bracket an IPv6
    /// address, as in user@[::1]:2222.
    #[arg(value_name = "TARGET")]
    target: String,
    /// The Computer's name for you.
    #[arg(long)]
    name: String,
    /// The default remote directory for relative paths; it must be an
    /// absolute path such as /srv/app. Leave it out to use the login
    /// directory.
    #[arg(long = "working-dir", alias = "workspace", value_name = "PATH")]
    workspace: Option<String>,
    /// Refuse every action that runs or writes on the host.
    #[arg(long)]
    read_only: bool,
    /// Let more than one Bot use it; this is the default.
    #[arg(long, conflicts_with = "exclusive")]
    shared: bool,
    /// Keep it to one Bot.
    #[arg(long)]
    exclusive: bool,
    #[command(flatten)]
    credential: CredentialArgs,
    /// The host key fingerprint you verified with the host, as SHA256:...
    #[arg(long, value_name = "SHA256:...")]
    fingerprint: Option<String>,
}

/// The arguments of `neha computer ssh update`.
#[derive(Args)]
pub(in crate::cli) struct UpdateArgs {
    /// The SSH Computer identifier.
    computer: Id,
    /// Its new name for you.
    #[arg(long)]
    name: Option<String>,
    /// Its new host.
    #[arg(long)]
    host: Option<String>,
    /// Its new TCP port.
    #[arg(long)]
    port: Option<u16>,
    /// Its new sign-in account.
    #[arg(long)]
    username: Option<String>,
    /// Replace the stored key with the private key in this file.
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = ["password", "password_file"]
    )]
    key_file: Option<PathBuf>,
    /// Replace the stored credential with a password from the environment or
    /// a prompt.
    #[arg(long)]
    password: bool,
    /// Read the new password from this file.
    #[arg(long, value_name = "PATH", conflicts_with = "password")]
    password_file: Option<PathBuf>,
    /// The default remote directory for relative paths; it must be an
    /// absolute path such as /srv/app. Leave it out to keep it; an empty
    /// value uses the login directory.
    #[arg(long = "working-dir", alias = "workspace", value_name = "PATH")]
    workspace: Option<String>,
    /// Refuse every action that runs or writes on the host.
    #[arg(long, value_name = "on|off")]
    read_only: Option<ReadOnly>,
    /// Let more than one Bot use it.
    #[arg(long, conflicts_with = "exclusive")]
    shared: bool,
    /// Keep it to one Bot.
    #[arg(long)]
    exclusive: bool,
    /// The new host key fingerprint, as SHA256:...
    #[arg(long, value_name = "SHA256:...")]
    fingerprint: Option<String>,
}

/// The arguments of `neha computer ssh upgrade`.
#[derive(Args)]
pub(in crate::cli) struct UpgradeArgs {
    /// The SSH Computer identifier.
    computer: Id,
    /// Upgrade without asking for confirmation.
    #[arg(long)]
    yes: bool,
    /// Download releases from this base URL instead of the official GitHub
    /// release for this Space's version.
    #[arg(long, value_name = "URL")]
    release_base: Option<String>,
}

/// Where a probe or an add reads its credential.
#[derive(Args)]
pub(in crate::cli) struct CredentialArgs {
    /// The private key to sign in with; NEHA_SSH_KEY_FILE names the default.
    #[arg(long, value_name = "PATH", conflicts_with = "password_file")]
    key_file: Option<PathBuf>,
    /// Read the SSH password from this file instead of prompting.
    #[arg(long, value_name = "PATH")]
    password_file: Option<PathBuf>,
}

/// Whether an SSH Computer refuses actions that run or write.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum ReadOnly {
    /// Refuse every action that runs or writes.
    On,
    /// Allow actions that run or write, after approval.
    Off,
}

/// One SSH endpoint a command names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    username: String,
    host: String,
    port: u16,
}

impl Target {
    /// Returns the endpoint a recorded Computer names.
    pub(super) fn from_config(config: &SshComputerConfig) -> Self {
        Self {
            username: config.username.clone(),
            host: config.host.clone(),
            port: config.port,
        }
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.host.contains(':') {
            write!(formatter, "{}@[{}]:{}", self.username, self.host, self.port)
        } else {
            write!(formatter, "{}@{}:{}", self.username, self.host, self.port)
        }
    }
}

/// Runs one `neha computer ssh` command.
pub(super) async fn run(command: SshCommand) -> Result<()> {
    match command {
        SshCommand::Probe(args) => probe(args).await,
        SshCommand::Add(args) => add(args).await,
        SshCommand::Update(args) => update(args).await,
        SshCommand::Upgrade(args) => upgrade(args).await,
    }
}

/// Checks an SSH host without recording it.
async fn probe(args: ProbeArgs) -> Result<()> {
    let credential = Credential::load()?;
    let ProbeArgs {
        target,
        computer,
        credential: source,
        fingerprint,
    } = args;
    if let Some(computer) = computer {
        let target = stored_target(&credential, computer).await?;
        let result = probe_call(&credential, &target, Some(computer), None, None).await?;
        report_probe(&target, &result, Tested::StoredCredential)
    } else {
        let target = parse_target(target.as_deref().unwrap_or_default())?;
        match fingerprint {
            Some(fingerprint) => {
                let auth = source.build()?;
                let result =
                    probe_call(&credential, &target, None, Some(&auth), Some(&fingerprint)).await?;
                report_probe(&target, &result, Tested::Credential)
            }
            None if source.names_credential() => {
                let fingerprint = confirm_host_key(&credential, &target, "continue").await?;
                let auth = source.build()?;
                let result =
                    probe_call(&credential, &target, None, Some(&auth), Some(&fingerprint)).await?;
                report_probe(&target, &result, Tested::Credential)
            }
            None => {
                let result = probe_call(&credential, &target, None, None, None).await?;
                report_probe(&target, &result, Tested::HostKey)?;
                if let Some(fingerprint) = &result.host_key_fingerprint {
                    println!();
                    println!(
                        "Verify this fingerprint with the host's operator. Then test sign-in with:"
                    );
                    println!("  neha computer ssh probe {target} --fingerprint {fingerprint}");
                    println!("A password is prompted; add --key-file to test a key instead.");
                }
                Ok(())
            }
        }
    }
}

/// Adds an SSH Computer after its host key and credential pass.
async fn add(args: AddArgs) -> Result<()> {
    let credential = Credential::load()?;
    let AddArgs {
        target,
        name,
        workspace,
        read_only,
        shared: _,
        exclusive,
        credential: source,
        fingerprint,
    } = args;
    let target = parse_target(&target)?;
    if name.trim().is_empty() {
        bail!("a Computer name is required");
    }
    let sharing = if exclusive {
        ComputerSharing::Exclusive
    } else {
        ComputerSharing::Shared
    };
    let fingerprint = match fingerprint {
        Some(fingerprint) => fingerprint,
        None => confirm_host_key(&credential, &target, "add the Computer").await?,
    };
    let auth = source.build()?;
    let result = probe_call(&credential, &target, None, Some(&auth), Some(&fingerprint)).await?;
    report_probe(&target, &result, Tested::Credential)?;
    if !result.sftp_ok {
        eprintln!(
            "Warning: the host opened no SFTP; file tools fail there, and shell actions still work."
        );
    }
    let view: ComputerView = client::command_typed(
        &credential,
        CommandCall::ComputerSshCreate(ComputerSshCreate {
            name,
            host: target.host.clone(),
            port: target.port,
            username: target.username.clone(),
            auth,
            host_key_fingerprint: fingerprint,
            working_dir: workspace,
            sharing,
            read_only,
        }),
    )
    .await?;
    println!(
        "Added SSH Computer {} ({}) at {target}.",
        view.id,
        escape_text(&view.name)
    );
    Ok(())
}

/// Changes one of the caller's SSH Computers.
async fn update(args: UpdateArgs) -> Result<()> {
    let credential = Credential::load()?;
    let UpdateArgs {
        computer,
        name,
        host,
        port,
        username,
        key_file,
        password,
        password_file,
        workspace,
        read_only,
        shared,
        exclusive,
        fingerprint,
    } = args;
    let replacing = key_file.is_some() || password || password_file.is_some();
    if name.is_none()
        && host.is_none()
        && port.is_none()
        && username.is_none()
        && !replacing
        && workspace.is_none()
        && read_only.is_none()
        && !shared
        && !exclusive
        && fingerprint.is_none()
    {
        bail!("nothing to change: pass at least one option, such as --name or --working-dir");
    }
    let sharing = if exclusive {
        Some(ComputerSharing::Exclusive)
    } else if shared {
        Some(ComputerSharing::Shared)
    } else {
        None
    };
    let host = host.map(|host| host.trim().to_owned());
    if host.as_deref() == Some("") {
        bail!("the new host is empty");
    }
    if port == Some(0) {
        bail!("the port is 1..=65535");
    }
    if let Some(name) = &name
        && name.trim().is_empty()
    {
        bail!("the new name is empty");
    }
    // The recorded settings say whether --host or --port names a new host
    // key, which only the caller can confirm.
    if (host.is_some() || port.is_some()) && fingerprint.is_none() {
        let recorded = stored_config(&credential, computer).await?;
        let changed_host = host.as_deref().is_some_and(|host| host != recorded.host);
        let changed_port = port.is_some_and(|port| port != recorded.port);
        if changed_host || changed_port {
            let target = Target {
                username: username
                    .clone()
                    .unwrap_or_else(|| recorded.username.clone()),
                host: host.clone().unwrap_or_else(|| recorded.host.clone()),
                port: port.unwrap_or(recorded.port),
            };
            bail!(
                "the host or port changes: verify the new host key with \
                 `neha computer ssh probe {target}` and pass --fingerprint SHA256:..."
            );
        }
    }
    let auth = if let Some(path) = &key_file {
        Some(private_key_auth(path)?)
    } else if password || password_file.is_some() {
        Some(password_auth(password_file.as_deref())?)
    } else {
        None
    };
    let read_only = read_only.map(|value| matches!(value, ReadOnly::On));
    let view: ComputerView = client::command_typed(
        &credential,
        CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            computer,
            name,
            host,
            port,
            username,
            auth,
            host_key_fingerprint: fingerprint,
            working_dir: workspace,
            sharing,
            read_only,
        }),
    )
    .await?;
    println!(
        "Updated SSH Computer {} ({}).",
        view.id,
        escape_text(&view.name)
    );
    Ok(())
}

/// Upgrades one SSH Computer to a Local Computer through the Space.
///
/// The command asks for confirmation first (unless `--yes` or stdin is not a
/// terminal, where it refuses instead of acting), starts the Space's
/// background job, and polls it until the new Local Computer is online. A
/// failure prints the failed step, the scrubbed reason, and the Space's manual
/// fallback command.
async fn upgrade(args: UpgradeArgs) -> Result<()> {
    let credential = Credential::load()?;
    let UpgradeArgs {
        computer,
        yes,
        release_base,
    } = args;
    let computers: Vec<ComputerView> =
        client::command_typed(&credential, CommandCall::ComputerList).await?;
    let view = computers
        .into_iter()
        .find(|view| view.id == computer)
        .with_context(|| format!("no Computer {computer} belongs to you"))?;
    if view.kind != "ssh" {
        bail!(
            "Computer {computer} is a {} Computer; only an SSH Computer can be upgraded to a Local Computer",
            escape_text(&view.kind)
        );
    }
    if view.ssh.as_ref().is_some_and(|ssh| ssh.read_only) {
        bail!(
            "SSH Computer {computer} is read-only, so it cannot be upgraded to a Local Computer; turn read-only off first"
        );
    }
    if let Some(base) = release_base.as_deref() {
        validate_release_base(base)?;
    }
    let label = format!("{} ({computer})", escape_text(&view.name));
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!(
                "stdin is not a terminal: pass --yes to upgrade SSH Computer {computer} without a prompt"
            );
        }
        print_upgrade_plan(&label, release_base.as_deref());
        confirm_destructive(
            false,
            &format!("Upgrade SSH Computer {label} to a Local Computer?"),
        )?;
    }
    let job = client::ssh_upgrade::start(&credential, computer, release_base.as_deref()).await?;
    println!("Upgrade job {job} started for SSH Computer {computer}.");
    let deadline = tokio::time::Instant::now() + UPGRADE_WAIT;
    let mut printed: Vec<String> = Vec::new();
    loop {
        let status = client::ssh_upgrade::status(&credential, computer, job).await?;
        // A poll can land after several steps already finished; print each
        // step once, in order, so the progress never skips one.
        for step in &status.completed {
            if !printed.contains(step) {
                println!("Step: {}", escape_text(step));
                printed.push(step.clone());
            }
        }
        if status.step != "done" && !printed.contains(&status.step) {
            println!("Step: {}", escape_text(&status.step));
            printed.push(status.step.clone());
        }
        match status.state.as_str() {
            "succeeded" => {
                let local = status
                    .computer
                    .map_or_else(|| "the new Local Computer".to_owned(), |id| id.to_string());
                println!("Upgraded to Local Computer {local}.");
                println!(
                    "The SSH Computer {computer} is kept; remove it yourself once the new Computer works."
                );
                return Ok(());
            }
            "failed" => {
                let step = escape_text(&status.step);
                let error = escape_text(status.error.as_deref().unwrap_or("the upgrade failed"));
                eprintln!("The upgrade failed at step {step}: {error}");
                if let Some(manual) = status.manual_command.as_deref() {
                    eprintln!("{manual}");
                }
                bail!("SSH Computer {computer} was not upgraded");
            }
            _ => {}
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "the upgrade job did not finish within {}s; run `neha computer list` to check for a new Local Computer, or retry",
                UPGRADE_WAIT.as_secs()
            );
        }
        tokio::time::sleep(UPGRADE_POLL).await;
    }
}

/// Prints what an upgrade will do before asking for confirmation.
fn print_upgrade_plan(label: &str, release_base: Option<&str>) {
    println!("Upgrade SSH Computer {label} to a Local Computer.");
    println!("The Space will:");
    for (index, (_, description)) in UPGRADE_STEPS.iter().enumerate() {
        println!("  {}. {description}", index + 1);
    }
    match release_base {
        Some(base) => println!("Releases are downloaded from {}.", escape_text(base)),
        None => println!(
            "The release is downloaded from the official GitHub release for this Space's version."
        ),
    }
    println!("The SSH Computer is kept; remove it yourself once the new Local Computer works.");
}

/// Checks a `--release-base` value's shape before the Space is asked to use it.
fn validate_release_base(value: &str) -> Result<()> {
    let trimmed = value.trim();
    let Some(url) = reqwest::Url::parse(trimmed).ok() else {
        bail!("--release-base must be an http or https URL");
    };
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || trimmed.chars().any(char::is_control)
        || trimmed.chars().any(char::is_whitespace)
    {
        bail!(
            "--release-base must be an http or https URL with no user name, password, query, or fragment"
        );
    }
    Ok(())
}

/// Reads one `user@host[:port]` target.
fn parse_target(text: &str) -> Result<Target> {
    let text = text.trim();
    if text.is_empty() {
        bail!("name the host as user@host, user@host:port, or user@[ipv6]:port");
    }
    let (username, rest) = text
        .split_once('@')
        .with_context(|| "the target needs a sign-in user, as in user@host")?;
    if username.is_empty() {
        bail!("the user name before @ is empty, as in user@host");
    }
    if rest.contains('@') {
        bail!("the target holds one @, as in user@host");
    }
    if username.chars().any(char::is_whitespace) || username.chars().any(char::is_control) {
        bail!("the user name holds no spaces or control characters");
    }
    let (host, port) = split_host_and_port(rest)?;
    if host.is_empty() {
        bail!("the host is empty, as in user@host");
    }
    if host.chars().any(char::is_whitespace) || host.chars().any(char::is_control) {
        bail!("the host holds no spaces or control characters");
    }
    Ok(Target {
        username: username.to_owned(),
        host: host.to_owned(),
        port,
    })
}

/// Splits `host`, `host:port`, `[ipv6]`, or `[ipv6]:port`.
fn split_host_and_port(rest: &str) -> Result<(&str, u16)> {
    let Some(bracketed) = rest.strip_prefix('[') else {
        let Some((host, port)) = rest.rsplit_once(':') else {
            return Ok((rest, DEFAULT_PORT));
        };
        if host.contains(':') {
            bail!("bracket an IPv6 address, as in user@[::1]:2222");
        }
        return Ok((host, parse_port(port)?));
    };
    let (host, after) = bracketed
        .split_once(']')
        .with_context(|| "the bracketed address has no closing ], as in user@[::1]:2222")?;
    if host.is_empty() {
        bail!("the bracketed host is empty, as in user@[::1]:2222");
    }
    if let Some(port) = after.strip_prefix(':') {
        return Ok((host, parse_port(port)?));
    }
    if !after.is_empty() {
        bail!("write the host as user@[ipv6] or user@[ipv6]:port, as in user@[::1]:2222");
    }
    Ok((host, DEFAULT_PORT))
}

/// Reads one port number.
fn parse_port(text: &str) -> Result<u16> {
    if text.is_empty() {
        bail!("the port after : is empty; write user@host:port or user@host");
    }
    let port: u16 = text.parse().with_context(|| {
        format!(
            "the port {} is not a number from 1 to 65535",
            escape_text(text)
        )
    })?;
    if port == 0 {
        bail!("the port is 1..=65535");
    }
    Ok(port)
}

/// Where one command's SSH credential comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CredentialSource {
    /// The `--key-file` argument.
    KeyFile(PathBuf),
    /// The `--password-file` argument.
    PasswordFile(PathBuf),
    /// `NEHA_SSH_KEY_FILE`, used only when no argument names a credential.
    EnvironmentKeyFile(PathBuf),
    /// `NEHA_SSH_PASSWORD`, a pipe, or a hidden prompt.
    Password,
}

impl CredentialArgs {
    /// Returns whether the caller named a credential to test.
    fn names_credential(&self) -> bool {
        self.key_file.is_some()
            || self.password_file.is_some()
            || env_path("NEHA_SSH_KEY_FILE").is_some()
            || env_value("NEHA_SSH_PASSWORD").is_some()
    }

    /// Returns where the credential comes from.
    ///
    /// An explicit argument wins over `NEHA_SSH_KEY_FILE`: a password file the
    /// caller named must not silently become the key in their environment.
    fn source(&self, environment_key_file: Option<PathBuf>) -> CredentialSource {
        if let Some(path) = &self.key_file {
            return CredentialSource::KeyFile(path.clone());
        }
        if let Some(path) = &self.password_file {
            return CredentialSource::PasswordFile(path.clone());
        }
        match environment_key_file {
            Some(path) => CredentialSource::EnvironmentKeyFile(path),
            None => CredentialSource::Password,
        }
    }

    /// Reads the credential the command names.
    fn build(&self) -> Result<SshAuthInput> {
        match self.source(env_path("NEHA_SSH_KEY_FILE")) {
            CredentialSource::KeyFile(path) | CredentialSource::EnvironmentKeyFile(path) => {
                private_key_auth(&path)
            }
            CredentialSource::PasswordFile(path) => password_auth(Some(&path)),
            CredentialSource::Password => password_auth(None),
        }
    }
}

/// Reads a private key file and its passphrase, when the key needs one.
fn private_key_auth(path: &Path) -> Result<SshAuthInput> {
    let private_key = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the SSH private key file {}", path.display()))?;
    let passphrase = match env_value("NEHA_SSH_PASSPHRASE") {
        Some(passphrase) => Some(passphrase),
        None if key_is_encrypted(&private_key) => {
            let passphrase = read_secret_input(
                "Private key passphrase: ",
                "NEHA_SSH_PASSPHRASE",
                None,
                "private key passphrase",
            )?;
            (!passphrase.is_empty()).then_some(passphrase)
        }
        None => None,
    };
    Ok(SshAuthInput::PrivateKey {
        private_key,
        passphrase,
    })
}

/// Reads a password from a file, an environment variable, a pipe, or a
/// prompt that hides the input.
fn password_auth(file: Option<&Path>) -> Result<SshAuthInput> {
    let password = match file {
        Some(path) => password_from_file(path)?,
        None => read_password()?,
    };
    Ok(SshAuthInput::Password { password })
}

/// Reads a password without echoing it.
fn read_password() -> Result<String> {
    let password = read_secret_input("SSH password: ", "NEHA_SSH_PASSWORD", None, "SSH password")?;
    if password.is_empty() {
        bail!("an SSH password is empty; no credential was sent");
    }
    Ok(password)
}

/// Reads a password from a file without its trailing line break.
fn password_from_file(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the SSH password file {}", path.display()))?;
    let password = text.strip_suffix('\n').unwrap_or(&text);
    let password = password.strip_suffix('\r').unwrap_or(password);
    if password.is_empty() {
        bail!("the SSH password file {} is empty", path.display());
    }
    Ok(password.to_owned())
}

/// Returns whether a key file names an encryption marker.
///
/// The CLI does not parse keys; the Space does. It only asks for a passphrase
/// when the file says the key has one.
fn key_is_encrypted(key: &str) -> bool {
    if key.contains("Proc-Type: 4,ENCRYPTED") {
        return true;
    }
    if let Some(encrypted) = openssh_key_encrypted(key) {
        return encrypted;
    }
    key.contains("ENCRYPTED") || key.contains("bcrypt")
}

/// Reads an OpenSSH private key's cipher name from its base64 body.
///
/// A modern `BEGIN OPENSSH PRIVATE KEY` file records `none` for an unencrypted
/// key and a cipher name (`aes256-ctr`, `aes256-cbc`,
/// `chacha20-poly1305@openssh.com`, …) plus a bcrypt KDF for an encrypted one.
/// The marker is binary inside the base64 body, so a plain text search cannot
/// see it.
fn openssh_key_encrypted(key: &str) -> Option<bool> {
    use base64::Engine as _;

    let body = key
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("-----"))
        .collect::<String>();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    let mut rest = bytes.as_slice();
    let magic = b"openssh-key-v1\0";
    if !rest.starts_with(magic) {
        return None;
    }
    rest = &rest[magic.len()..];
    let cipher = openssh_string(&mut rest)?;
    let kdf = openssh_string(&mut rest)?;
    Some(cipher != b"none" || kdf != b"none")
}

/// Reads one SSH string (a four-byte big-endian length and its bytes).
fn openssh_string<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = rest.get(..4)?;
    let length = u32::from_be_bytes(length.try_into().ok()?) as usize;
    let body = rest.get(4..4 + length)?;
    *rest = &rest[4 + length..];
    Some(body)
}

/// Returns a non-empty environment value.
fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Returns a non-empty path from an environment variable.
fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// Returns one recorded SSH Computer's settings, when the caller owns it.
async fn stored_config(credential: &Credential, computer: Id) -> Result<SshComputerConfig> {
    let computers: Vec<ComputerView> =
        client::command_typed(credential, CommandCall::ComputerList).await?;
    let view = computers
        .into_iter()
        .find(|view| view.id == computer)
        .with_context(|| format!("no Computer {computer} belongs to you"))?;
    view.ssh
        .with_context(|| format!("Computer {computer} is not an SSH Computer"))
}

/// Returns the endpoint one recorded SSH Computer names.
async fn stored_target(credential: &Credential, computer: Id) -> Result<Target> {
    Ok(Target::from_config(
        &stored_config(credential, computer).await?,
    ))
}

/// The `computer_ssh_probe` call one probe sends.
fn probe_command(
    target: &Target,
    computer: Option<Id>,
    auth: Option<&SshAuthInput>,
    fingerprint: Option<&str>,
) -> CommandCall {
    CommandCall::ComputerSshProbe(ComputerSshProbe {
        computer,
        host: target.host.clone(),
        port: target.port,
        username: target.username.clone(),
        auth: auth.cloned(),
        host_key_fingerprint: fingerprint.map(str::to_owned),
    })
}

/// Runs one probe and reads its answer.
async fn probe_call(
    credential: &Credential,
    target: &Target,
    computer: Option<Id>,
    auth: Option<&SshAuthInput>,
    fingerprint: Option<&str>,
) -> Result<SshProbeResult> {
    client::command_typed(
        credential,
        probe_command(target, computer, auth, fingerprint),
    )
    .await
}

/// What one probe tested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tested {
    /// The host key only; no credential was sent.
    HostKey,
    /// The credential in this command.
    Credential,
    /// The credential the Space stored for the Computer.
    StoredCredential,
}

/// Prints one probe answer.
fn print_probe(target: &Target, result: &SshProbeResult, tested: Tested) {
    println!("Host: {target}");
    println!("Reachable: {}", yes_no(result.reachable));
    if let Some(fingerprint) = &result.host_key_fingerprint {
        match result.key_type.as_deref() {
            Some(key_type) => println!(
                "Host key: {} ({})",
                escape_text(fingerprint),
                escape_text(key_type)
            ),
            None => println!("Host key: {}", escape_text(fingerprint)),
        }
    }
    if !result.methods.is_empty() {
        let methods: Vec<String> = result
            .methods
            .iter()
            .map(|method| escape_text(method))
            .collect();
        println!("Sign-in methods: {}", methods.join(", "));
    }
    match tested {
        Tested::HostKey => {}
        Tested::Credential | Tested::StoredCredential => {
            let stored = if tested == Tested::StoredCredential {
                " (stored credential)"
            } else {
                ""
            };
            println!(
                "Authentication: {}{stored}",
                if result.auth_ok { "ok" } else { "failed" }
            );
            println!("SFTP: {}", yes_no(result.sftp_ok));
            if let Some(directory) = &result.default_cwd {
                println!("Default directory: {}", escape_text(directory));
            }
        }
    }
}

/// Prints one probe answer, and ends the command when it failed.
fn report_probe(target: &Target, result: &SshProbeResult, tested: Tested) -> Result<()> {
    print_probe(target, result, tested);
    match probe_failure(target, result, tested) {
        Some(failure) => bail!("{failure}"),
        None => Ok(()),
    }
}

/// Returns why a probe answer ends the command in failure.
fn probe_failure(target: &Target, result: &SshProbeResult, tested: Tested) -> Option<String> {
    if !result.reachable {
        return Some(
            result
                .error
                .clone()
                .unwrap_or_else(|| format!("{target} did not answer")),
        );
    }
    if tested != Tested::HostKey && !result.auth_ok {
        return Some(
            result
                .error
                .clone()
                .unwrap_or_else(|| format!("the credential did not sign in to {target}")),
        );
    }
    None
}

/// Runs the host-key step and returns the fingerprint the user confirmed.
async fn confirm_host_key(
    credential: &Credential,
    target: &Target,
    purpose: &str,
) -> Result<String> {
    let result = probe_call(credential, target, None, None, None).await?;
    print_probe(target, &result, Tested::HostKey);
    if let Some(failure) = probe_failure(target, &result, Tested::HostKey) {
        bail!("{failure}");
    }
    let fingerprint = result
        .host_key_fingerprint
        .clone()
        .with_context(|| format!("{target} answered without a host key fingerprint"))?;
    if !std::io::stdin().is_terminal() {
        bail!(
            "stdin is not a terminal: verify the fingerprint above, then pass \
             --fingerprint {fingerprint} to {purpose} without a prompt"
        );
    }
    print!("Trust this host key and continue? [y/N] ");
    std::io::stdout()
        .flush()
        .context("cannot write the prompt")?;
    let mut answer = String::new();
    if std::io::stdin()
        .read_line(&mut answer)
        .context("cannot read the answer")?
        == 0
    {
        bail!("the host key was not trusted: no answer was given");
    }
    let answer = answer.trim();
    if !(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")) {
        bail!("the host key was not trusted: no credential was sent");
    }
    Ok(fingerprint)
}

/// Returns yes or no for one printed fact.
fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::Parser as _;
    use neha::id::Id;
    use neha::surface::SshAuthInput;

    use super::super::ComputerCommand;
    use super::{
        ReadOnly, SshCommand, key_is_encrypted, parse_target, probe_command, validate_release_base,
    };
    use crate::cli::{Cli, Top};

    /// Parses one command line and returns its `computer` command.
    fn parsed(arguments: &[&str]) -> ComputerCommand {
        match Cli::try_parse_from(arguments).unwrap().command {
            Top::Computer { command } => command,
            _ => panic!("expected a computer command"),
        }
    }

    #[test]
    fn a_target_reads_a_user_a_host_and_a_port() {
        assert_eq!(
            parse_target("ada@example.com").unwrap().to_string(),
            "ada@example.com:22"
        );
        assert_eq!(
            parse_target("ada@example.com:2222").unwrap().to_string(),
            "ada@example.com:2222"
        );
        assert_eq!(
            parse_target("ada@[::1]:2222").unwrap().to_string(),
            "ada@[::1]:2222"
        );
        assert_eq!(
            parse_target("ada@[::1]").unwrap().to_string(),
            "ada@[::1]:22"
        );
    }

    #[test]
    fn a_target_refuses_a_form_it_cannot_read() {
        for text in [
            "",
            "example.com",
            "ada@",
            "@example.com",
            "ada@example.com:",
            "ada@example.com:0",
            "ada@example.com:70000",
            "ada@example.com:ssh",
            "ada@[::1]x",
            "a da@example.com",
            "ada@exa mple.com",
            "ada@example@example.com",
        ] {
            assert!(parse_target(text).is_err(), "{text:?} was read");
        }
        // A bare IPv6 address is ambiguous with host:port, so it needs
        // brackets.
        let error = parse_target("ada@::1").unwrap_err().to_string();
        assert!(error.contains("bracket"), "{error}");
    }

    #[test]
    fn the_ssh_commands_parse_their_options() {
        let ComputerCommand::Ssh { command } = parsed(&[
            "neha",
            "computer",
            "ssh",
            "probe",
            "ada@example.com",
            "--fingerprint",
            "SHA256:abc",
        ]) else {
            panic!("expected computer ssh");
        };
        let SshCommand::Probe(args) = command else {
            panic!("expected ssh probe");
        };
        assert_eq!(args.target.as_deref(), Some("ada@example.com"));
        assert_eq!(args.fingerprint.as_deref(), Some("SHA256:abc"));

        let computer = Id::new();
        let id = computer.to_string();
        let ComputerCommand::Ssh { command } = parsed(&[
            "neha",
            "computer",
            "ssh",
            "probe",
            "--computer",
            id.as_str(),
        ]) else {
            panic!("expected computer ssh");
        };
        let SshCommand::Probe(args) = command else {
            panic!("expected ssh probe");
        };
        assert_eq!(args.target, None);
        assert_eq!(args.computer, Some(computer));
        // A target and --computer name the same host twice.
        assert!(
            Cli::try_parse_from([
                "neha",
                "computer",
                "ssh",
                "probe",
                "ada@example.com",
                "--computer",
                id.as_str(),
            ])
            .is_err()
        );

        let ComputerCommand::Ssh { command } = parsed(&[
            "neha",
            "computer",
            "ssh",
            "add",
            "ada@example.com:2222",
            "--name",
            "Build Box",
            "--exclusive",
            "--read-only",
            "--key-file",
            "/home/ada/.ssh/id_ed25519",
        ]) else {
            panic!("expected computer ssh");
        };
        let SshCommand::Add(args) = command else {
            panic!("expected ssh add");
        };
        assert_eq!(args.target, "ada@example.com:2222");
        assert_eq!(args.name, "Build Box");
        assert!(args.exclusive);
        assert!(args.read_only);
        assert_eq!(
            args.credential.key_file.as_deref(),
            Some(Path::new("/home/ada/.ssh/id_ed25519"))
        );

        let ComputerCommand::Ssh { command } = parsed(&[
            "neha",
            "computer",
            "ssh",
            "update",
            id.as_str(),
            "--read-only",
            "off",
            "--host",
            "new.example.com",
            "--password",
        ]) else {
            panic!("expected computer ssh");
        };
        let SshCommand::Update(args) = command else {
            panic!("expected ssh update");
        };
        assert_eq!(args.computer, computer);
        assert!(matches!(args.read_only, Some(ReadOnly::Off)));
        assert_eq!(args.host.as_deref(), Some("new.example.com"));
        assert!(args.password);

        // An add names one credential source.
        assert!(
            Cli::try_parse_from([
                "neha",
                "computer",
                "ssh",
                "add",
                "ada@example.com",
                "--name",
                "Build Box",
                "--key-file",
                "/home/ada/key",
                "--password-file",
                "/home/ada/password",
            ])
            .is_err()
        );
    }

    #[test]
    fn an_explicit_credential_argument_wins_over_the_environment_key_file() {
        use std::path::PathBuf;

        use super::{CredentialArgs, CredentialSource};

        let source = |key_file: Option<&str>,
                      password_file: Option<&str>,
                      environment_key_file: Option<&str>| {
            CredentialArgs {
                key_file: key_file.map(PathBuf::from),
                password_file: password_file.map(PathBuf::from),
            }
            .source(environment_key_file.map(PathBuf::from))
        };
        let environment_key = "/home/ada/.ssh/id_ed25519";

        // A named password file must not silently become the environment key.
        assert_eq!(
            source(None, Some("/home/ada/password"), Some(environment_key)),
            CredentialSource::PasswordFile(PathBuf::from("/home/ada/password"))
        );
        assert_eq!(
            source(Some("/home/ada/key"), None, Some(environment_key)),
            CredentialSource::KeyFile(PathBuf::from("/home/ada/key"))
        );
        assert_eq!(
            source(None, None, Some(environment_key)),
            CredentialSource::EnvironmentKeyFile(PathBuf::from(environment_key))
        );
        assert_eq!(source(None, None, None), CredentialSource::Password);
    }

    #[test]
    fn an_update_takes_one_credential_source() {
        let computer = Id::new().to_string();
        let update = |extra: &[&str]| {
            let mut arguments = vec!["neha", "computer", "ssh", "update", computer.as_str()];
            arguments.extend_from_slice(extra);
            Cli::try_parse_from(arguments)
        };

        assert!(update(&["--password"]).is_ok());
        assert!(update(&["--password-file", "/home/ada/password"]).is_ok());
        assert!(update(&["--key-file", "/home/ada/key"]).is_ok());
        for (what, extra) in [
            (
                "a password and a password file",
                &["--password", "--password-file", "/home/ada/password"][..],
            ),
            (
                "a key and a password",
                &["--key-file", "/home/ada/key", "--password"][..],
            ),
            (
                "a key and a password file",
                &[
                    "--key-file",
                    "/home/ada/key",
                    "--password-file",
                    "/home/ada/password",
                ][..],
            ),
        ] {
            let error = update(extra)
                .err()
                .unwrap_or_else(|| panic!("{what} must not parse"));
            assert!(error.to_string().contains("cannot be used with"), "{error}");
        }
    }

    #[test]
    fn a_probe_call_keeps_the_credential_in_the_auth_field() {
        use neha::surface::CommandCall;

        let target = parse_target("ada@example.com:2222").unwrap();
        let auth = SshAuthInput::PrivateKey {
            private_key: "KEY-CONTENT".to_owned(),
            passphrase: Some("PASS-CONTENT".to_owned()),
        };
        let call = probe_command(&target, None, Some(&auth), Some("SHA256:pinned"));
        let text = serde_json::to_string(&call).unwrap();
        // The secret appears once on the wire, so no other field carries it.
        assert_eq!(text.matches("KEY-CONTENT").count(), 1, "{text}");
        assert_eq!(text.matches("PASS-CONTENT").count(), 1, "{text}");
        let CommandCall::ComputerSshProbe(probe) = call else {
            panic!("expected computer_ssh_probe");
        };
        assert_eq!(probe.auth.as_ref(), Some(&auth));
        assert_eq!(probe.host, "example.com");
        assert_eq!(probe.port, 2222);
        assert_eq!(probe.username, "ada");
        assert_eq!(probe.computer, None);
        assert_eq!(probe.host_key_fingerprint.as_deref(), Some("SHA256:pinned"));
    }

    #[test]
    fn the_upgrade_command_parses_its_options() {
        let computer = Id::new();
        let id = computer.to_string();
        let ComputerCommand::Ssh { command } =
            parsed(&["neha", "computer", "ssh", "upgrade", id.as_str()])
        else {
            panic!("expected computer ssh");
        };
        let SshCommand::Upgrade(args) = command else {
            panic!("expected ssh upgrade");
        };
        assert_eq!(args.computer, computer);
        assert!(!args.yes);
        assert_eq!(args.release_base, None);

        let ComputerCommand::Ssh { command } = parsed(&[
            "neha",
            "computer",
            "ssh",
            "upgrade",
            id.as_str(),
            "--yes",
            "--release-base",
            "https://mirror.example.com/neha/releases",
        ]) else {
            panic!("expected computer ssh");
        };
        let SshCommand::Upgrade(args) = command else {
            panic!("expected ssh upgrade");
        };
        assert!(args.yes);
        assert_eq!(
            args.release_base.as_deref(),
            Some("https://mirror.example.com/neha/releases")
        );

        // The identifier is required and must be a Computer id.
        assert!(
            Cli::try_parse_from(["neha", "computer", "ssh", "upgrade"]).is_err(),
            "the upgrade names its Computer"
        );
    }

    #[test]
    fn an_upgrade_release_base_is_an_http_or_https_url_without_credentials() {
        assert!(validate_release_base("https://mirror.example.com/neha/releases").is_ok());
        assert!(validate_release_base("http://127.0.0.1:8080/releases").is_ok());
        for bad in [
            "",
            "ftp://mirror.example.com/neha",
            "file:///tmp/releases",
            "https://user:secret@mirror.example.com/neha",
            "https://mirror.example.com/neha?token=x",
            "https://mirror.example.com/neha#frag",
        ] {
            assert!(validate_release_base(bad).is_err(), "{bad:?} was accepted");
        }
        let error = validate_release_base("https://user:secret@mirror.example.com/neha")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn the_space_option_parses_beside_a_target() {
        for arguments in [
            vec![
                "neha",
                "--target",
                "saved-space",
                "computer",
                "ssh",
                "probe",
                "ada@example.com",
            ],
            vec![
                "neha",
                "computer",
                "ssh",
                "probe",
                "ada@example.com",
                "--target",
                "saved-space",
            ],
        ] {
            let cli = Cli::try_parse_from(arguments).unwrap();
            assert_eq!(cli.target.as_deref(), Some("saved-space"));
            let Top::Computer {
                command:
                    ComputerCommand::Ssh {
                        command: SshCommand::Probe(args),
                    },
            } = cli.command
            else {
                panic!("expected ssh probe");
            };
            assert_eq!(args.target.as_deref(), Some("ada@example.com"));
        }
    }

    #[test]
    fn a_credential_debug_names_no_secret() {
        let credentials = [
            SshAuthInput::PrivateKey {
                private_key: "KEY-CONTENT".to_owned(),
                passphrase: Some("PASS-CONTENT".to_owned()),
            },
            SshAuthInput::Password {
                password: "PASSWORD-CONTENT".to_owned(),
            },
        ];
        for credential in credentials {
            let debug = format!("{credential:?}");
            assert!(!debug.contains("CONTENT"), "{debug}");
        }
    }

    #[test]
    fn a_key_file_names_its_encryption() {
        use base64::Engine as _;

        assert!(key_is_encrypted(
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n"
        ));

        // A real encrypted OpenSSH ED25519 key (passphrase `test`). The
        // bcrypt marker is in the decoded body, never in the PEM text.
        let encrypted = "-----BEGIN OPENSSH PRIVATE KEY-----\n\
b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHIAAAAGYmNyeXB0AAAAGAAAABD1phlku5\n\
A2G7Q9iP+DcOc9AAAAEAAAAAEAAAAzAAAAC3NzaC1lZDI1NTE5AAAAIHeLC1lWiCYrXsf/\n\
85O/pkbUFZ6OGIt49PX3nw8iRoXEAAAAkKRF0st5ZI7xxo9g6A4m4l6NarkQre3mycqNXQ\n\
dP3jryYgvsCIBAA5jMWSjrmnOTXhidqcOy4xYCrAttzSnZ/cUadfBenL+DQq6neffw7j8r\n\
0tbCxVGp6yCQlKrgSZf6c0Hy7dNEIU2bJFGxLe6/kWChcUAt/5Ll5rI7DVQPJdLgehLzvv\n\
sJWR7W+cGvJ/vLsw==\n\
-----END OPENSSH PRIVATE KEY-----";
        assert!(key_is_encrypted(encrypted));

        let mut body = b"openssh-key-v1\0".to_vec();
        for value in [&b"none"[..], &b"none"[..], &b""[..]] {
            body.extend_from_slice(&(value.len() as u32).to_be_bytes());
            body.extend_from_slice(value);
        }
        let plain = format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----",
            base64::engine::general_purpose::STANDARD.encode(body)
        );
        assert!(!key_is_encrypted(&plain));
        assert!(!key_is_encrypted(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nnot base64\n"
        ));
    }
}
