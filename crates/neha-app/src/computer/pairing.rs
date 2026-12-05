//! Pairing, tickets, and the configuration paths that protect their secrets.

use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use neha::id::Id;
use serde::{Deserialize, Serialize};

use crate::client::{self, Credential};
use neha_space::diagnostics::scrub_error;

/// What a paired machine remembers between starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Config {
    /// The Space's base URL.
    pub(super) space_url: String,
    /// The Computer this machine is.
    pub(super) computer: String,
    /// The token the Space admits this machine with.
    pub(super) token: String,
    /// The directory that holds one folder per Bot.
    pub(super) workspace: PathBuf,
}

impl Config {
    /// Loads the saved pairing.
    pub(super) fn load() -> Result<Self> {
        refuse_older_pairing()?;
        Self::load_from(&config_path()?)
    }

    /// Loads the pairing saved at one path.
    pub(super) fn load_from(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| {
            format!(
                "not paired: {} is missing; run `neha computer pair`",
                path.display()
            )
        })?;
        serde_json::from_slice(&bytes).context("the saved computer configuration is corrupt")
    }

    /// Reads the identity, token, origin, and mount a worker container gets.
    pub(super) fn from_worker_env() -> Result<Self> {
        let space_url = normalized_worker_url(
            &std::env::var("NEHA_WORKER_SPACE_URL").context("NEHA_WORKER_SPACE_URL is not set")?,
        )
        .context("NEHA_WORKER_SPACE_URL is not usable")?;
        let computer =
            std::env::var("NEHA_WORKER_COMPUTER").context("NEHA_WORKER_COMPUTER is not set")?;
        let token = std::env::var("NEHA_WORKER_TOKEN").context("NEHA_WORKER_TOKEN is not set")?;
        let workspace = std::env::var_os("NEHA_WORKER_WORKSPACE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/workspace"));
        if token.trim().is_empty() {
            bail!("NEHA_WORKER_TOKEN is empty");
        }
        computer
            .parse::<Id>()
            .context("NEHA_WORKER_COMPUTER is not an identifier")?;
        std::fs::create_dir_all(&workspace)
            .with_context(|| format!("cannot create {}", workspace.display()))?;
        let workspace = std::fs::canonicalize(&workspace)
            .with_context(|| format!("cannot resolve {}", workspace.display()))?;

        Ok(Self {
            space_url,
            computer,
            token,
            workspace,
        })
    }

    /// Saves the pairing at one path, readable only by this machine user.
    pub(super) fn save_to(&self, path: &Path) -> Result<()> {
        client::write_private(path, &serde_json::to_vec(self)?)
    }
}

/// Pairs this machine with the Space on this machine, without a code.
///
/// The ticket normally comes from the file `neha serve` wrote. A Space that
/// started without an Admin writes none; a signed-in CLI asks the Space for one
/// instead. The pairing is saved in the configuration directory, and
/// `neha computer run` then serves it.
pub async fn pair(
    space: Option<String>,
    ticket_file: Option<PathBuf>,
    workspace: Option<PathBuf>,
    yes: bool,
) -> Result<()> {
    refuse_older_pairing()?;
    // A session credential left in the working directory by the old resolver
    // is a secret a Bot could read; refuse to pair when it cannot be cleaned.
    migrate_legacy_credential()?;

    // A Workspace the configuration directory would leak into is refused
    // before anything reaches a Space.
    let config_directory = config_directory()?;
    let (workspace, default_workspace) = match workspace {
        Some(path) => (path, false),
        None => (default_workspace()?, true),
    };
    refuse_workspace(&config_directory, &workspace)?;

    // The explicit Space decides the flow before any ticket is read or any
    // request is made: a Space on another machine pairs through a code, while
    // a loopback Space keeps the local ticket.
    let explicit_space = space.as_deref().map(normalized_any_space_url).transpose()?;
    let remote_space = explicit_space
        .clone()
        .filter(|origin| !is_loopback_space_url(origin));
    if let Some(remote_space) = remote_space {
        if ticket_file.is_some() {
            bail!(
                "--ticket-file pairs with a Space on this machine; leave it out when \
                 --space names another machine"
            );
        }
        return pair_remote(
            remote_space,
            workspace,
            &config_directory,
            default_workspace,
            yes,
        )
        .await;
    }

    // Everything up to the confirmation only reads local files. The User must
    // see the pairing target before any request leaves this machine, and a
    // ticket or session that names a different Space is refused without one.
    let credential = Credential::load_untargeted().ok();
    let saved = saved_session_origin(credential.as_ref())?;
    let (ticket, used_ticket_file) = match ticket_file {
        Some(path) => {
            let ticket = read_ticket(&path)?;
            (ticket, Some(path))
        }
        None => {
            let standard_config = standard_config_from_env();
            let found = standard_config
                .as_deref()
                .map(found_tickets)
                .unwrap_or_default();
            // With several tickets waiting and no --space, a loopback saved
            // session names the Space to match. A remote session is not a
            // local ticket's target.
            let target = match explicit_space.as_deref() {
                Some(space) => Some(normalized_space_url(space)?),
                None if found.len() <= 1 => None,
                None => Some(
                    saved
                        .as_deref()
                        .filter(|url| is_loopback_space_url(url))
                        .map(normalized_space_url)
                        .transpose()?
                        .context(
                            "several Space tickets are waiting; pass --space or --ticket-file \
                             to choose one",
                        )?,
                ),
            };
            match choose_ticket(found, target.as_deref())? {
                Some(found) => (found.ticket, Some(found.file)),
                None => (
                    Ticket {
                        ticket: String::new(),
                        url: None,
                    },
                    None,
                ),
            }
        }
    };
    let (space_url, ticket, needs_ticket) = if used_ticket_file.is_some() {
        if let (Some(ticket_url), Some(explicit)) =
            (ticket.url.as_deref(), explicit_space.as_deref())
        {
            check_ticket_space(ticket_url, explicit)?;
        }
        let space_url = match (explicit_space.as_deref(), ticket.url.as_deref()) {
            (Some(space), _) => normalized_space_url(space)?,
            (None, Some(ticket_url)) => normalized_space_url(ticket_url)?,
            (None, None) => local_session_origin(saved.as_deref())
                .context("pass --space, or pair with a ticket that names its Space")?,
        };
        (space_url, ticket.ticket, false)
    } else {
        let saved = saved.context(
            "there is no local pairing ticket; run `neha serve` on this machine, or sign \
             in with `neha login`",
        )?;
        let space_url = match explicit_space.as_deref() {
            Some(space) => normalized_space_url(space)?,
            None if is_loopback_space_url(&saved) => saved.clone(),
            None => bail!(
                "there is no local pairing ticket; pass --space {saved} to pair this machine \
                 with that Space"
            ),
        };
        let saved = local_session_origin(Some(&saved)).context(
            "the saved session belongs to another Space; pass --space with this machine's Space",
        )?;
        // The fallback asks the Space this session belongs to for a ticket;
        // sending the session's token anywhere else is refused.
        check_saved_origin(&space_url, &saved)?;
        (space_url, String::new(), true)
    };

    if !confirm_pairing(&space_url, yes)? {
        println!("Pairing cancelled.");
        return Ok(());
    }

    std::fs::create_dir_all(&workspace)
        .with_context(|| format!("cannot create {}", workspace.display()))?;
    if default_workspace {
        client::restrict(&workspace, 0o700)?;
    }
    let workspace = std::fs::canonicalize(&workspace)
        .with_context(|| format!("cannot resolve {}", workspace.display()))?;
    refuse_workspace(&config_directory, &workspace)?;

    let ticket = if needs_ticket {
        let credential = credential.as_ref().context(
            "there is no local pairing ticket; run `neha serve` on this machine, or sign in \
             with `neha login`",
        )?;
        client::request_ticket(&space_url, &credential.token)
            .await
            .with_context(|| format!("cannot ask the Space at {space_url} for a pairing ticket"))?
    } else {
        ticket
    };

    let paired = client::pair_with_ticket(&space_url, &ticket)
        .await
        .with_context(|| format!("this Computer could not pair with the Space at {space_url}"))?;
    let config = Config {
        space_url,
        computer: paired.computer,
        token: paired.credential,
        workspace,
    };
    config.save_to(&config_path()?)?;
    println!(
        "Paired Computer {} with {}.",
        config.computer, config.space_url
    );

    // A used ticket is dead; remove the file so a rerun cannot try it again.
    // The Space removes it too when it claims the ticket, so a missing file is
    // success rather than a warning.
    if let Some(path) = &used_ticket_file {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(
                target: "neha::computer",
                event = "computer.ticket.cleanup.failed",
                error_message = scrub_error(&error.to_string()).as_str(),
                "cannot delete the used pairing ticket"
            ),
        }
    }

    Ok(())
}

/// Pairs this machine with a Space reached over the network.
///
/// The machine starts a pairing and prints a code; a signed-in User approves
/// it on any client, and this machine polls until the Space records its
/// Computer. No local ticket, saved session, or loopback address is involved.
async fn pair_remote(
    space_url: String,
    workspace: PathBuf,
    config_directory: &Path,
    default_workspace: bool,
    yes: bool,
) -> Result<()> {
    if !confirm_pairing(&space_url, yes)? {
        println!("Pairing cancelled.");
        return Ok(());
    }

    std::fs::create_dir_all(&workspace)
        .with_context(|| format!("cannot create {}", workspace.display()))?;
    if default_workspace {
        client::restrict(&workspace, 0o700)?;
    }
    let workspace = std::fs::canonicalize(&workspace)
        .with_context(|| format!("cannot resolve {}", workspace.display()))?;
    refuse_workspace(config_directory, &workspace)?;
    let workspace_text = workspace
        .to_str()
        .context("the Workspace path is not valid UTF-8; pairing needs a text path")?;

    let machine = machine_name();
    let token = client::random_secret();
    let poll_secret = client::random_secret();
    let started = client::start_pairing(&space_url, &machine, workspace_text, &token, &poll_secret)
        .await
        .with_context(|| format!("cannot start pairing with the Space at {space_url}"))?;
    println!(
        "To pair this Computer, sign in to {space_url} and enter code {} (expires in {} minutes).",
        display_pairing_code(&started.code),
        started.expires_in.div_ceil(60)
    );
    println!("Waiting for approval...");

    let computer = wait_for_remote_approval(&space_url, &started, &poll_secret)
        .await
        .with_context(|| format!("cannot poll the pairing at {space_url}"))?;
    let config = Config {
        space_url: space_url.clone(),
        computer,
        token,
        workspace,
    };
    config.save_to(&config_path()?)?;
    println!(
        "Paired Computer {} with {}.",
        config.computer, config.space_url
    );

    Ok(())
}

/// Waits for a User to approve one remote pairing.
///
/// A poll that fails for a reason other than the Space forgetting the pairing
/// is retried: the machine has not saved its token yet, so giving up after one
/// connection reset could leave an approved Computer on the Space that this
/// machine can never serve. Every request and sleep shares one deadline.
pub(super) async fn wait_for_remote_approval(
    space_url: &str,
    started: &client::StartedPairing,
    poll_secret: &str,
) -> Result<String> {
    let Some(mut budget) = crate::client::PollBudget::new(started.expires_in, started.interval)
    else {
        bail!("the Space announced an unusable pairing lifetime");
    };
    loop {
        let Some(timeout) = budget.request_timeout() else {
            bail!(
                "the pairing code expired before a User approved it; run \
                 `neha computer pair --space {space_url}` again"
            );
        };
        let outcome = tokio::time::timeout(
            timeout,
            client::poll_pairing(space_url, &started.device, poll_secret),
        )
        .await;
        let wait = match outcome {
            Ok(Ok(client::PairingPoll::Pending)) => budget.interval(),
            Ok(Ok(client::PairingPoll::Approved { computer })) => return Ok(computer),
            Ok(Ok(client::PairingPoll::Gone)) => bail!(
                "the pairing code expired or was replaced before a User approved it; run \
                 `neha computer pair --space {space_url}` again"
            ),
            Ok(Err(error)) => {
                eprintln!("warning: a pairing poll failed; retrying: {error:#}");
                budget.retry_delay()
            }
            Err(_) => {
                eprintln!("warning: a pairing poll timed out; retrying");
                budget.retry_delay()
            }
        };
        let Some(wait) = budget.pause(wait) else {
            continue;
        };
        tokio::time::sleep(wait).await;
    }
}

/// Returns a worker Space URL without a trailing slash.
///
/// Unlike a Local Computer's loopback-only pairing, a worker container reaches
/// the Space over the deployment's public origin; credentials in the URL are
/// still refused because the origin is logged.
pub(super) fn normalized_worker_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() {
        bail!("the Space URL is empty");
    }
    let parsed =
        reqwest::Url::parse(url).context("the Space URL must be an absolute http(s) URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("the Space URL must start with http:// or https://");
    }
    if parsed.host_str().is_none() {
        bail!("the Space URL has no host");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("the Space URL must not carry credentials");
    }

    Ok(url.to_owned())
}

/// Returns a Space origin without a trailing slash, refusing a non-loopback one.
///
/// The local ticket and the saved CLI session both describe a Space on this
/// machine. Sending either to anything else would hand a secret to another
/// origin, so this path names the allowed hosts.
pub(super) fn normalized_space_url(url: &str) -> Result<String> {
    let parsed = parsed_space_origin(url)?;
    let host = parsed
        .host_str()
        .map(str::to_owned)
        .context("the Space URL has no host")?;
    if !is_loopback_host(&host) {
        bail!(
            "this pairing path uses a Space on this machine: \
             the Space URL must use 127.0.0.1, ::1, or localhost, not {host}"
        );
    }

    Ok(parsed.origin().ascii_serialization())
}

/// Returns a Space origin, allowing one reached over the network.
///
/// A remote Space must use https: the machine sends its pairing token and its
/// daemon credential there, and only the system's certificate store is trusted.
pub(crate) fn normalized_any_space_url(url: &str) -> Result<String> {
    let parsed = parsed_space_origin(url)?;
    let host = parsed
        .host_str()
        .map(str::to_owned)
        .context("the Space URL has no host")?;
    if parsed.scheme() == "http" && !is_loopback_host(&host) {
        bail!("a Space reached over the network must use https, not http");
    }

    Ok(parsed.origin().ascii_serialization())
}

/// Parses one Space origin, leaving the scheme's trust rule to the caller.
fn parsed_space_origin(url: &str) -> Result<reqwest::Url> {
    let value = url.trim().trim_end_matches('/');
    if value.is_empty() {
        bail!("the Space URL is empty");
    }
    let parsed =
        reqwest::Url::parse(value).context("the Space URL must be an absolute http(s) URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("the Space URL must start with http:// or https://");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("the Space URL must not carry credentials");
    }
    if parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() {
        bail!("the Space URL must be an origin with no path, query, or fragment");
    }

    Ok(parsed)
}

/// Returns whether a Space origin is the Space on this machine.
pub(super) fn is_loopback_space_url(origin: &str) -> bool {
    reqwest::Url::parse(origin)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| is_loopback_host(&host))
}

/// Returns whether a host names this machine's loopback.
fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    // RFC 6761 reserves `.localhost` for this machine; the multi-Space
    // development example opens `work.localhost` over http.
    host == "127.0.0.1" || host == "::1" || host == "localhost" || host.ends_with(".localhost")
}

/// Returns the name this machine reports to a remote Space.
///
/// The pairing names the Computer in the record, so the User sees the machine
/// name rather than a generic one. The value is bounded and control-free
/// because it reaches a terminal and the record.
pub(crate) fn machine_name() -> String {
    let name = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_default();
    let name: String = name
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let name = name.trim();
    if name.is_empty() {
        return "Computer".to_owned();
    }

    name.chars().take(64).collect()
}

/// Returns the name a CLI Session shows beside its machine.
///
/// The machine stays first so the Sessions list groups terminals together.
/// `NEHA_SESSION_NAME` names the terminal or process when the caller knows it;
/// otherwise a Unix terminal device or the process id distinguishes clients.
pub(crate) fn cli_session_name() -> String {
    let terminal = std::env::var("NEHA_SESSION_NAME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(terminal_identifier);
    session_name(&machine_name(), &terminal)
}

/// Joins and sanitises the two parts of a CLI Session name.
fn session_name(machine: &str, terminal: &str) -> String {
    let clean = |value: &str| {
        value
            .chars()
            .filter(|character| !character.is_control())
            .collect::<String>()
            .trim()
            .to_owned()
    };
    let machine = clean(machine);
    let terminal = clean(terminal);
    let machine = if machine.is_empty() {
        "Computer"
    } else {
        &machine
    };
    let terminal = if terminal.is_empty() {
        "cli"
    } else {
        &terminal
    };
    let machine = truncate_session_part(machine, 128);
    let terminal = truncate_session_part(terminal, 256 - machine.len() - " · ".len());
    format!("{machine} · {terminal}")
}

/// Truncates one Session-name part without splitting a UTF-8 character.
fn truncate_session_part(value: &str, maximum: usize) -> String {
    if value.len() <= maximum {
        return value.to_owned();
    }
    let mut end = maximum;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

/// Reads the terminal device when stdin is a terminal, falling back to pid.
fn terminal_identifier() -> String {
    #[cfg(target_os = "linux")]
    if std::io::stdin().is_terminal() {
        for descriptor in 0..=2 {
            let path = format!("/proc/self/fd/{descriptor}");
            if let Ok(target) = std::fs::read_link(path)
                && let Some(name) = terminal_name_from_path(&target)
            {
                return name.to_owned();
            }
        }
    }
    format!("pid-{}", std::process::id())
}

/// Returns the terminal device name beneath `/dev`, when the path names one.
fn terminal_name_from_path(path: &Path) -> Option<&str> {
    let name = path.strip_prefix("/dev/").ok()?.to_str()?;
    (name.starts_with("pts/") || name.starts_with("tty")).then_some(name)
}

/// Shows a pairing code the way a User types it.
pub(crate) fn display_pairing_code(code: &str) -> String {
    let mut letters = code.chars();
    let first: String = letters.by_ref().take(4).collect();
    let rest: String = letters.collect();
    if first.chars().count() == 4 && rest.chars().count() == 4 {
        format!("{first}-{rest}")
    } else {
        code.to_owned()
    }
}

#[cfg(test)]
mod session_name_tests {
    use std::path::Path;

    use super::{session_name, terminal_name_from_path};

    #[test]
    fn a_cli_session_name_keeps_the_machine_first() {
        assert_eq!(session_name("pluto", "pts-2"), "pluto · pts-2");
        assert_eq!(session_name("pluto", "dsh"), "pluto · dsh");
    }

    #[test]
    fn a_cli_session_name_is_control_free_and_at_most_256_bytes() {
        let name = session_name("plu\nto", "dsh\t2");
        assert_eq!(name, "pluto · dsh2");
        let name = session_name("pluto", &"終".repeat(200));
        assert!(name.len() <= 256, "{} bytes", name.len());
        assert!(!name.chars().any(char::is_control));
        let name = session_name(&"機".repeat(100), "dsh");
        assert!(name.len() <= 256, "{} bytes", name.len());
        assert!(name.ends_with(" · dsh"), "{name}");
    }

    #[test]
    fn a_terminal_path_names_the_device_under_dev() {
        assert_eq!(
            terminal_name_from_path(Path::new("/dev/pts/2")),
            Some("pts/2")
        );
        assert_eq!(
            terminal_name_from_path(Path::new("/dev/tty1")),
            Some("tty1")
        );
        assert_eq!(terminal_name_from_path(Path::new("/dev/null")), None);
        assert_eq!(terminal_name_from_path(Path::new("/tmp/pts/2")), None);
    }
}

/// The ticket file a Space writes for this machine.
const TICKET_NAME: &str = "local-computer.ticket";

/// The ticket a Space wrote for this machine's first pairing.
#[derive(Debug)]
pub(super) struct Ticket {
    /// The one-use pairing secret.
    pub(super) ticket: String,
    /// The Space URL the ticket file names, when it names one.
    pub(super) url: Option<String>,
}

/// Returns the configuration directory that holds this machine's Neha files.
#[cfg(windows)]
pub(super) fn config_directory() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("NEHA_COMPUTER_HOME").map(PathBuf::from) {
        return Ok(path);
    }
    let Some(base) = windows_config_base() else {
        bail!(
            "LOCALAPPDATA is not set; set NEHA_COMPUTER_HOME to the directory that holds this machine's Neha files"
        );
    };

    Ok(base.join("Neha").join("computer"))
}

/// Returns the configuration directory that holds this machine's Neha files.
#[cfg(not(windows))]
pub(super) fn config_directory() -> Result<PathBuf> {
    config_directory_from(
        std::env::var_os("NEHA_COMPUTER_HOME").map(PathBuf::from),
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Returns the per-user base directory Windows uses for Neha state.
#[cfg(windows)]
fn windows_config_base() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
}

/// Returns the configuration directory from the variables that may name it.
///
/// `NEHA_COMPUTER_HOME` wins outright; otherwise the platform's per-user
/// configuration directory holds `neha`. A relative `XDG_CONFIG_HOME` is
/// ignored, as the XDG base directory specification requires.
pub(super) fn config_directory_from(
    computer_home: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
) -> Result<PathBuf> {
    if let Some(path) = computer_home {
        return Ok(path);
    }
    let Some(directory) = standard_config_directory(xdg_config_home, user_home) else {
        bail!(
            "HOME is not set; set NEHA_COMPUTER_HOME to the directory that holds this machine's Neha files"
        );
    };

    Ok(directory)
}

/// Returns the per-user configuration directory the CLI and the Space share.
///
/// `NEHA_COMPUTER_HOME` does not move it: the Space writes its ticket there and
/// the CLI keeps its session credential there.
#[cfg(windows)]
pub(super) fn standard_config_directory(
    _xdg_config_home: Option<PathBuf>,
    _user_home: Option<PathBuf>,
) -> Option<PathBuf> {
    windows_config_base().map(|base| base.join("Neha"))
}

/// Returns the per-user configuration directory the CLI and the Space share.
///
/// `NEHA_COMPUTER_HOME` does not move it: the Space writes its ticket there and
/// the CLI keeps its session credential there.
#[cfg(not(windows))]
pub(super) fn standard_config_directory(
    xdg_config_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
) -> Option<PathBuf> {
    xdg_config_home
        .filter(|path| path.is_absolute())
        .or_else(|| user_home.map(|home| home.join(".config")))
        .map(|base| base.join("neha"))
}

/// Returns the resolved path of the CLI session credential.
///
/// The resolver is shared by the CLI and the daemon's hidden roots, and it
/// never returns a relative path:
/// - `NEHA_CREDENTIAL` wins; a relative value is resolved against the working
///   directory so the file it names is the file the daemon hides;
/// - otherwise the standard configuration directory (`$XDG_CONFIG_HOME/neha`,
///   with a relative XDG ignored per the XDG base directory specification, or
///   `$HOME/.config/neha`);
/// - with none of them there is nowhere safe to keep a session, so this is an
///   error instead of a cwd-relative fallback a Bot could read.
pub(crate) fn credential_path() -> Result<PathBuf> {
    let cwd = std::env::current_dir().context("cannot read the working directory")?;

    credential_path_from(
        std::env::var_os("NEHA_CREDENTIAL").map(PathBuf::from),
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
        &cwd,
    )
}

/// Returns the credential path for known environment values.
pub(super) fn credential_path_from(
    neha_credential: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
    cwd: &Path,
) -> Result<PathBuf> {
    if let Some(path) = neha_credential {
        let path = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };

        return Ok(resolved_path(&path));
    }
    let Some(directory) = standard_config_directory(xdg_config_home, user_home) else {
        bail!(
            "cannot find a place for the session credential: set HOME, XDG_CONFIG_HOME, or NEHA_CREDENTIAL"
        );
    };
    let directory = if directory.is_absolute() {
        directory
    } else {
        cwd.join(directory)
    };

    Ok(resolved_path(&directory.join("credential.json")))
}

/// Removes a session credential written by the old cwd-relative resolver.
///
/// Before this resolver existed, a relative `XDG_CONFIG_HOME` made the CLI
/// save the session under that relative path — inside whatever directory the
/// User ran the command in, which is exactly where a Bot's shell may read it.
/// The resolved file wins; when it is missing the old credential is moved
/// there, and the old file is always removed. A cleanup failure is an error:
/// leaving a plaintext session in a Bot-readable directory is not a warning.
pub(crate) fn migrate_legacy_credential() -> Result<()> {
    let cwd = std::env::current_dir().context("cannot read the working directory")?;

    migrate_legacy_credential_for(
        &cwd,
        std::env::var_os("NEHA_CREDENTIAL").map(PathBuf::from),
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Migrates the legacy credential for known environment values.
pub(super) fn migrate_legacy_credential_for(
    cwd: &Path,
    neha_credential: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    user_home: Option<PathBuf>,
) -> Result<()> {
    let Some(legacy) = legacy_relative_credential_path(
        cwd,
        neha_credential.as_deref(),
        xdg_config_home.as_deref(),
    ) else {
        return Ok(());
    };
    if !legacy.exists() {
        return Ok(());
    }
    let target = credential_path_from(neha_credential, xdg_config_home, user_home, cwd)?;

    migrate_legacy_credential_between(&target, &legacy)
}

/// Moves `legacy` to `target` unless they are the same directory entry.
///
/// The copy reads through the old name (a symbolic link's target is read), but
/// the cleanup removes the name itself: for a symbolic link that is the link,
/// never the file it points at.
fn migrate_legacy_credential_between(target: &Path, legacy: &Path) -> Result<()> {
    if same_directory_entry(target, legacy) {
        // cwd == HOME and XDG_CONFIG_HOME == ".config" resolve to one entry;
        // it already sits in the hidden configuration directory, so it stays
        // exactly where it is.
        return Ok(());
    }
    if !target.exists() {
        let bytes = std::fs::read(legacy)
            .with_context(|| format!("cannot read the older credential at {}", legacy.display()))?;
        client::write_private(target, &bytes)?;
    }
    std::fs::remove_file(legacy).with_context(|| {
        format!(
            "cannot remove the older session credential {}",
            legacy.display()
        )
    })?;

    Ok(())
}

/// Returns whether two paths name the same directory entry.
///
/// Only the parent directory is resolved; the final name is kept as written.
/// Resolving the last component would make a hard link under another name look
/// like the same entry (it is not — the old name still exists and must go) and
/// would turn a symbolic link into its target (whose name must never be
/// removed).
fn same_directory_entry(left: &Path, right: &Path) -> bool {
    match (
        resolved_directory_entry(left),
        resolved_directory_entry(right),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

/// Returns the resolved parent directory plus the path's final name.
fn resolved_directory_entry(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let name = path.file_name()?;

    Some(resolved_path(parent).join(name))
}

/// Returns the cwd-relative credential path the old resolver used, if any.
///
/// The final name is preserved even when it is a symbolic link: migration must
/// remove the link, not the file it points at.
pub(super) fn legacy_relative_credential_path(
    cwd: &Path,
    neha_credential: Option<&Path>,
    xdg_config_home: Option<&Path>,
) -> Option<PathBuf> {
    // A relative NEHA_CREDENTIAL now resolves against the cwd to the very file
    // the old resolver wrote, so there is nothing to migrate.
    if neha_credential.is_some() {
        return None;
    }
    let xdg = xdg_config_home?;
    if xdg.is_absolute() {
        return None;
    }

    resolved_directory_entry(&cwd.join(xdg).join("neha").join("credential.json"))
}

/// Returns the path of the saved pairing.
fn config_path() -> Result<PathBuf> {
    Ok(config_directory()?.join("computer.json"))
}

/// Returns the path a pairing was saved at before the configuration moved.
fn older_pairing_path(user_home: &Path) -> PathBuf {
    user_home.join(".neha").join("computer.json")
}

/// Refuses to pair or serve while a pairing from the old default exists.
///
/// The old file is never migrated: it may name a stale Workspace or Computer,
/// and its credential is authorization material a Bot could reach. The User
/// removes it and pairs again.
fn refuse_older_pairing() -> Result<()> {
    refuse_older_pairing_from(std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

/// Refuses at a known home, for tests and for the check above.
pub(super) fn refuse_older_pairing_from(user_home: Option<&Path>) -> Result<()> {
    if let Some(user_home) = user_home
        && older_pairing_path(user_home).exists()
    {
        bail!(
            "an older pairing is at ~/.neha/computer.json; remove it and run `neha computer pair` again"
        );
    }

    Ok(())
}

/// A Space ticket found on disk, with the file it came from.
#[derive(Debug)]
pub(super) struct FoundTicket {
    /// The file the ticket was read from.
    pub(super) file: PathBuf,
    /// The ticket itself.
    pub(super) ticket: Ticket,
}

/// Returns the standard per-user configuration directory from the environment.
fn standard_config_from_env() -> Option<PathBuf> {
    standard_config_directory(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Returns every Space ticket under `<config>/spaces/<home-key>/`.
///
/// Each Space writes its own ticket; only a ticket that names its Space can be
/// matched, so a file without a URL is skipped. Unreadable or corrupt files
/// are skipped too: another Space's in-progress file must not break pairing.
pub(super) fn found_tickets(standard_config: &Path) -> Vec<FoundTicket> {
    let Ok(entries) = std::fs::read_dir(standard_config.join("spaces")) else {
        return Vec::new();
    };
    let mut tickets = Vec::new();
    for entry in entries.flatten() {
        let file = entry.path().join(TICKET_NAME);
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Ok(ticket) = parse_ticket(&text) else {
            continue;
        };
        if ticket.url.is_none() {
            continue;
        }
        tickets.push(FoundTicket { file, ticket });
    }
    tickets.sort_by(|left, right| left.file.cmp(&right.file));

    tickets
}

/// Chooses the one ticket for `target`, or `None` to ask the Space instead.
///
/// With no known target, exactly one waiting ticket is unambiguous. Anything
/// ambiguous is an error: pairing this machine with the wrong Space because a
/// directory happened to hold two tickets is not a choice to guess.
pub(super) fn choose_ticket(
    found: Vec<FoundTicket>,
    target: Option<&str>,
) -> Result<Option<FoundTicket>> {
    let Some(target) = target else {
        return match found.len() {
            0 => Ok(None),
            1 => Ok(found.into_iter().next()),
            _ => bail!(
                "several Space tickets are waiting; pass --space or --ticket-file to choose one"
            ),
        };
    };
    let target = normalized_space_url(target)?;
    let mut matching = found.into_iter().filter(|found| {
        found
            .ticket
            .url
            .as_deref()
            .and_then(|url| normalized_space_url(url).ok())
            .is_some_and(|url| url == target)
    });
    let ticket = matching.next();
    if matching.next().is_some() {
        bail!("several Space tickets match {target}; pass --ticket-file with the one to use");
    }

    Ok(ticket)
}

/// Reads one ticket file.
fn read_ticket(path: &Path) -> Result<Ticket> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the ticket file {}", path.display()))?;
    parse_ticket(&text).with_context(|| format!("the ticket file {} is not usable", path.display()))
}

/// Parses a ticket file: one line with the ticket, or JSON with a URL too.
pub(super) fn parse_ticket(text: &str) -> Result<Ticket> {
    let text = text.trim();
    if text.is_empty() {
        bail!("the ticket is empty");
    }
    if text.starts_with('{') {
        #[derive(Deserialize)]
        struct JsonTicket {
            ticket: String,
            #[serde(default)]
            url: Option<String>,
        }
        let file: JsonTicket =
            serde_json::from_str(text).context("the ticket is not a JSON ticket")?;
        let ticket = file.ticket.trim().to_owned();
        if ticket.is_empty() {
            bail!("the JSON ticket is empty");
        }
        let url = file
            .url
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty());

        return Ok(Ticket { ticket, url });
    }

    Ok(Ticket {
        ticket: text.lines().next().unwrap_or_default().trim().to_owned(),
        url: None,
    })
}

/// Returns the saved CLI session's Space origin, when there is one.
///
/// The saved session may name a remote Space; the caller decides whether the
/// local-ticket path may use it. A malformed saved URL is an error, never a
/// fallback: the HTTP ticket route would otherwise send the session's bearer
/// token to whatever host the stale or edited file names.
pub(super) fn saved_session_origin(credential: Option<&Credential>) -> Result<Option<String>> {
    credential
        .map(|credential| normalized_any_space_url(&credential.url))
        .transpose()
}

/// Returns the saved session's origin only when it is this machine's Space.
pub(super) fn local_session_origin(saved: Option<&str>) -> Option<String> {
    saved
        .filter(|origin| is_loopback_space_url(origin))
        .map(str::to_owned)
}

/// Refuses a ticket that names a different Space than `--space` does.
pub(super) fn check_ticket_space(ticket_url: &str, space: &str) -> Result<()> {
    let ticket = normalized_space_url(ticket_url)?;
    let space = normalized_space_url(space)?;
    if ticket != space {
        bail!("the ticket belongs to {ticket}; pair with that Space or leave out --space");
    }

    Ok(())
}

/// Refuses to send the saved session to a Space it does not belong to.
pub(super) fn check_saved_origin(space: &str, saved: &str) -> Result<()> {
    if !same_origin(space, saved)? {
        bail!("the saved session belongs to {saved}");
    }

    Ok(())
}

/// Returns whether two URLs share a scheme, host, and port.
pub(super) fn same_origin(left: &str, right: &str) -> Result<bool> {
    let left =
        reqwest::Url::parse(left).with_context(|| format!("{left:?} is not an absolute URL"))?;
    let right =
        reqwest::Url::parse(right).with_context(|| format!("{right:?} is not an absolute URL"))?;

    Ok(left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default())
}

/// Prints the pairing target and returns whether the User confirmed it.
///
/// A non-interactive run must say `--yes`: silently pairing this machine with
/// whatever URL a script passed would skip the one decision pairing asks for.
fn confirm_pairing(space: &str, yes: bool) -> Result<bool> {
    use std::io::IsTerminal as _;

    if !confirmation_needed(yes, std::io::stdin().is_terminal())? {
        return Ok(true);
    }
    print!("Pair this Computer with the Space at {space}? [y/N] ");
    std::io::stdout()
        .flush()
        .context("cannot write the prompt")?;
    let mut answer = String::new();
    let read = std::io::stdin()
        .read_line(&mut answer)
        .context("cannot read the answer")?;
    if read == 0 {
        return Ok(false);
    }

    Ok(answer_is_yes(&answer))
}

/// Returns whether the prompt must be shown, refusing an unattended run.
///
/// `--yes` answers the prompt; a non-interactive run without it is an error,
/// because silently pairing this machine with whatever URL a script passed
/// would skip the one decision pairing asks for.
pub(super) fn confirmation_needed(yes: bool, interactive: bool) -> Result<bool> {
    if yes {
        return Ok(false);
    }
    if !interactive {
        bail!(
            "pairing is not confirmed: stdin is not a terminal; pass --yes to pair without a prompt"
        );
    }

    Ok(true)
}

/// Returns whether a prompt answer means yes.
pub(super) fn answer_is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Returns the directory that holds one folder per Bot by default.
#[cfg(windows)]
fn default_workspace() -> Result<PathBuf> {
    let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
        bail!("USERPROFILE is not set; pass --workspace to choose where the Bot Workspaces live");
    };

    Ok(home.join("Neha").join("workspaces"))
}

/// Returns the directory that holds one folder per Bot by default.
#[cfg(not(windows))]
fn default_workspace() -> Result<PathBuf> {
    default_workspace_from(std::env::var_os("HOME").map(PathBuf::from))
}

/// Returns the default Workspace root beside the machine user's home.
pub(super) fn default_workspace_from(user_home: Option<PathBuf>) -> Result<PathBuf> {
    let Some(user_home) = user_home else {
        bail!("HOME is not set; pass --workspace to choose where the Bot Workspaces live");
    };

    Ok(user_home.join(".neha").join("workspaces"))
}

/// Returns the configuration directory as the runtimes must hide it.
///
/// The daemon passes this root to every Bot runtime: it holds the channel
/// credential in `computer.json`, so neither a Bot's file tools nor its sandbox
/// may reach it.
pub(super) fn hidden_roots() -> Result<Vec<PathBuf>> {
    hidden_roots_for(
        config_directory()?,
        standard_config_from_env(),
        &credential_path()?,
    )
}

/// Returns the directories a Bot must not reach, resolved and de-duplicated.
///
/// The daemon's configuration directory holds the channel credential, the
/// per-user configuration directory holds the CLI's session credential and the
/// Space tickets, and `NEHA_CREDENTIAL` may move that session file into a
/// directory of its own. The roots are directories even when the files inside
/// them do not exist yet: the directories are created here, so a file created
/// later inside one is still covered by the sandbox's mount and by the file
/// tools' prefix check.
pub(super) fn hidden_roots_for(
    config_directory: PathBuf,
    standard_config: Option<PathBuf>,
    credential: &Path,
) -> Result<Vec<PathBuf>> {
    let mut candidates = vec![config_directory];
    if let Some(directory) = standard_config {
        candidates.push(directory);
    }
    // The credential's own directory is hidden even when NEHA_CREDENTIAL is
    // relative or the standard configuration directory is unavailable: the
    // resolver points at the file the CLI actually uses.
    let parent = credential
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .with_context(|| {
            format!(
                "the session credential {} has no directory to hide",
                credential.display()
            )
        })?;
    candidates.push(parent);
    // The roots must exist before the daemon starts; creating a hidden root
    // later would leave the files already there unprotected.
    for candidate in &candidates {
        std::fs::create_dir_all(candidate)
            .with_context(|| format!("cannot create {}", candidate.display()))?;
    }
    let mut seen = std::collections::HashSet::new();
    let mut roots = Vec::new();
    for candidate in candidates {
        let root = std::fs::canonicalize(&candidate)
            .with_context(|| format!("cannot resolve {}", candidate.display()))?;
        if seen.insert(root.clone()) {
            roots.push(root);
        }
    }

    Ok(roots)
}

/// Returns the files the file tools must refuse even when they appear later.
///
/// These are the daemon configuration, the CLI session credential, and the
/// per-Space ticket directory. The sandbox hides their directories; the file
/// tools run with the machine user's rights, so they get the paths themselves,
/// existing or not.
pub(super) fn denied_paths() -> Result<Vec<PathBuf>> {
    Ok(denied_paths_from(
        config_path().ok(),
        credential_path()?,
        standard_config_from_env(),
    ))
}

/// Returns the deny list for known paths.
///
/// The credential path comes from [`credential_path_from`], the same resolver
/// the daemon uses to choose hidden directories: a relative `XDG_CONFIG_HOME`
/// cannot put the credential outside the hidden configuration directory.
pub(super) fn denied_paths_from(
    config_path: Option<PathBuf>,
    credential_path: PathBuf,
    standard_config: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = config_path {
        paths.push(resolved_path(&path));
    }
    paths.push(resolved_path(&credential_path));
    if let Some(file) = credential_path.file_name().and_then(|name| name.to_str()) {
        paths.push(resolved_path(
            &credential_path.with_file_name(format!("{file}.deployment")),
        ));
    }
    if let Some(directory) = standard_config {
        paths.push(resolved_path(&directory.join("spaces")));
    }

    paths
}

/// Refuses a Workspace and the configuration directory that contains each
/// other.
///
/// The configuration directory is a hidden root, and a Bot's write root may
/// neither hold it nor sit inside it. Both paths are resolved, so a symlink
/// between them cannot make the check miss; the parts that do not exist yet
/// are compared lexically.
pub(super) fn refuse_workspace(config_directory: &Path, workspace: &Path) -> Result<()> {
    let directory = resolved_path(config_directory);
    let workspace = resolved_path(workspace);
    if workspace.starts_with(&directory) {
        bail!(
            "the workspace {} is inside the Computer's configuration directory {}; \
             choose a workspace outside it",
            workspace.display(),
            directory.display()
        );
    }
    if directory.starts_with(&workspace) {
        bail!(
            "the Computer's configuration directory {} is inside the workspace {}; \
             choose a workspace that does not contain it",
            directory.display(),
            workspace.display()
        );
    }

    Ok(())
}

/// Resolves a path through the symlinks of the longest existing prefix.
///
/// A path that does not exist yet compares as if its missing tail stayed where
/// it was named, which is enough for a containment check before creation.
fn resolved_path(path: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |dir| dir.join(path))
    };
    let mut existing = path.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(resolved) = std::fs::canonicalize(existing) {
            let mut resolved = resolved;
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        let Some(name) = existing.file_name() else {
            return path;
        };
        missing.push(name.to_owned());
        match existing.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => existing = parent,
            _ => return path,
        }
    }
}
