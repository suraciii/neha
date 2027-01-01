//! Pairing, tickets, and the configuration paths that protect their secrets.

use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::client::{self, Credential};
use crate::direct::DirectTargetExt as _;
use neha::diagnostics::scrub_error;
use neha_computer_daemon::daemon::{
    Config, DirectTarget as SavedDirectTarget, config_directory, is_loopback_space_url,
    normalized_any_space_url, normalized_space_url, space_key_for, space_key_of,
    standard_config_directory,
};

/// Converts the CLI's runtime direct target into the pairing table's saved
/// shape (both now share the canonical [`neha::direct::DirectTarget`]).
pub(super) fn saved_direct_target(target: &crate::direct::DirectTarget) -> SavedDirectTarget {
    target.clone()
}

/// Converts a saved direct target back into the CLI's dialer shape.
pub(super) fn direct_target_from_saved(target: &SavedDirectTarget) -> crate::direct::DirectTarget {
    target.clone()
}

/// Returns the canonical peer origin a direct connect code names.
fn peer_origin_from_code(code: &neha_p2p::ConnectCodeV1) -> String {
    let endpoint_id = URL_SAFE_NO_PAD.encode(code.space_endpoint_id.as_bytes());
    crate::direct::DirectTarget {
        endpoint_id,
        hints: Vec::new(),
        relay_url: None,
        ca_sha256: None,
        qad_port: None,
        relay_token: None,
        cookie_name: None,
        space_id: None,
        space_address: None,
        space_name: None,
    }
    .peer_origin()
}

/// Loads the one pairing saved at one path.
#[cfg(all(test, feature = "test-support"))]
pub(super) fn load_one(path: &Path) -> Result<Config> {
    Pairings::load_from(path)?.one()
}

/// Returns a copy with its Space URL and key canonicalized.
pub(super) fn normalized(mut config: Config) -> Result<Config> {
    config.space_url = normalized_any_space_url(&config.space_url)
        .context("the saved Space URL is not usable; run `neha computer pair` again")?;
    config.space_key = space_key_of(&config.space_url);
    Ok(config)
}

/// Checks one saved record in full.
///
/// The CLI and the desktop shell both read the pairing table, and this is the
/// one reader that decides what a usable record is; the shell only consumes
/// `computer pairings --json`. A record that fails any rule makes the whole
/// table unusable, so no reader shows one row of a broken file. The errors
/// never echo the stored token, URL, or key.
fn validate(config: &Config) -> Result<()> {
    let canonical = normalized(config.clone()).context(
        "the saved computer configuration has an unusable Space URL; \
         run `neha computer pair` again",
    )?;
    if config.space_url != canonical.space_url {
        bail!(
            "the saved computer configuration has a Space URL that is not a plain \
             origin; run `neha computer pair` again"
        );
    }
    // A record's key must be its URL's own, which a Local Space's port change
    // still satisfies.
    if config.space_key != canonical.space_key {
        // Do not echo the stored URL or key: a pairing error is printed, and
        // both values are part of the machine's private configuration.
        bail!(
            "the saved computer configuration has a Space key that does not match its \
             URL; run `neha computer pair` again"
        );
    }
    config
        .computer
        .parse::<Id>()
        .context("the saved computer configuration has an unusable Computer identifier")?;
    if !usable_token(&config.token) {
        bail!("the saved computer configuration has an unusable token");
    }
    if let Err(error) = recorded_workspace_path(&config.workspace) {
        bail!("the saved computer configuration has an unusable working directory: {error}");
    }
    if config.max_background_processes == 0 {
        bail!(
            "the saved computer configuration has an unusable background process limit; \
             it must be at least 1"
        );
    }
    if let Some(saved) = &config.direct {
        let target = direct_target_from_saved(saved);
        if !target.is_usable() {
            bail!(
                "the saved computer configuration has an unusable direct target; \
                 run `neha computer pair --connect` again"
            );
        }
        if config.space_url != target.peer_origin() {
            bail!(
                "the saved computer configuration's direct target does not match its Space \
                 origin; run `neha computer pair --connect` again"
            );
        }
    }

    Ok(())
}

/// Saves the pairing at one path, readable only by this machine user.
#[cfg(all(test, feature = "test-support"))]
pub(super) fn save_config(config: &Config, path: &Path) -> Result<()> {
    Pairings::single(config.clone()).save_to(path)
}

/// Whether a pairing token can be saved and served: present, with no
/// surrounding whitespace a bearer header would carry along.
pub(super) fn usable_token(token: &str) -> bool {
    !token.is_empty() && token.trim() == token
}

/// The version of the pairing document this build reads and writes.
const PAIRINGS_VERSION: u64 = 2;

/// Everything this machine remembers about the Spaces it serves.
///
/// Version 2 holds one record per Space.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Pairings {
    spaces: Vec<Config>,
}

/// A version 2 document as it is written.
#[derive(Serialize)]
struct Document<'a> {
    version: u64,
    spaces: &'a [Config],
}

/// A saved document of any version.
#[derive(Deserialize)]
struct SavedDocument {
    version: u64,
    spaces: Vec<Config>,
}

impl Pairings {
    /// Loads every saved pairing.
    pub(super) fn load() -> Result<Self> {
        Self::load_from(&config_path()?)
    }

    /// Loads every saved pairing, or returns `None` when none is saved.
    pub(super) fn load_optional() -> Result<Option<Self>> {
        Self::load_optional_from(&config_path()?)
    }

    /// Loads the pairings saved at one path.
    pub(super) fn load_from(path: &Path) -> Result<Self> {
        match Self::load_optional_from(path)? {
            Some(pairings) => Ok(pairings),
            None => bail!(
                "not paired: {} is missing; run `neha computer pair`",
                path.display()
            ),
        }
    }

    /// Loads the pairings saved at one path, or `None` when it does not exist.
    fn load_optional_from(path: &Path) -> Result<Option<Self>> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        Self::parse(&bytes).map(Some).with_context(|| {
            format!(
                "the saved computer configuration {} is not usable",
                path.display()
            )
        })
    }

    /// Reads a version 2 document.
    fn parse(bytes: &[u8]) -> Result<Self> {
        let value: serde_json::Value =
            serde_json::from_slice(bytes).context("the saved computer configuration is corrupt")?;
        let document: SavedDocument =
            serde_json::from_value(value).context("the saved computer configuration is corrupt")?;
        if document.version != PAIRINGS_VERSION {
            bail!(
                "the saved computer configuration has version {}, which this Neha does not read",
                document.version
            );
        }
        Self::validated(document.spaces)
    }

    /// Checks every record and refuses a file that pairs one Space twice.
    fn validated(spaces: Vec<Config>) -> Result<Self> {
        for space in &spaces {
            validate(space)?;
        }
        let mut seen = std::collections::HashSet::new();
        for space in &spaces {
            if !seen.insert(space.space_key.clone()) {
                bail!(
                    "the saved computer configuration pairs the Space {} twice; remove one entry",
                    space.space_key
                );
            }
        }
        Ok(Self { spaces })
    }

    /// Pairs one Space in a document of its own.
    #[cfg(test)]
    fn single(config: Config) -> Self {
        Self {
            spaces: vec![config],
        }
    }

    /// Returns the one pairing, refusing a document that holds several.
    #[cfg(all(test, feature = "test-support"))]
    fn one(&self) -> Result<Config> {
        match self.spaces.as_slice() {
            [config] => Ok(config.clone()),
            [] => bail!(
                "not paired: this machine has no saved Local Computer; run `neha computer pair`"
            ),
            _ => bail!("this machine is paired with several Spaces; pass --space to choose one"),
        }
    }

    /// The Spaces this machine serves.
    pub(super) fn spaces(&self) -> &[Config] {
        &self.spaces
    }

    /// Whether the machine is paired with no Space.
    pub(super) fn is_empty(&self) -> bool {
        self.spaces.is_empty()
    }

    /// Finds one pairing by its `space_key` or `space_url`.
    pub(super) fn find(&self, space: &str) -> Result<Option<Config>> {
        let url = normalized_any_space_url(space).context("--space is not a usable Space URL")?;
        let key = space_key_for(&url)?;
        Ok(self
            .spaces
            .iter()
            .find(|saved| {
                saved.space_key == key
                    || space_key_of(&saved.space_url) == key
                    || saved.space_url == url
                    || same_origin(&saved.space_url, &url).unwrap_or(false)
            })
            .cloned())
    }

    /// Records one pairing, replacing the record with the same Space key.
    pub(super) fn upsert(&mut self, config: Config) {
        match self
            .spaces
            .iter_mut()
            .find(|saved| saved.space_key == config.space_key)
        {
            Some(saved) => *saved = config,
            None => self.spaces.push(config),
        }
    }

    /// Stores a renewed relay grant for one direct pairing.
    ///
    /// Only the token changes; the rest of the record stays as the pairing
    /// wrote it, and the write re-reads the table under the machine's lock.
    pub(super) fn save_direct_relay_token(space_key: &str, relay_token: &str) -> Result<()> {
        Self::save_direct_relay_token_at(&config_path()?, space_key, relay_token)
    }

    /// Stores a renewed relay grant in the table at one path.
    fn save_direct_relay_token_at(path: &Path, space_key: &str, relay_token: &str) -> Result<()> {
        Self::update_at(path, |saved| {
            let Some(direct) = saved
                .spaces
                .iter_mut()
                .find(|saved| saved.space_key == space_key)
                .and_then(|saved| saved.direct.as_mut())
            else {
                bail!("the direct pairing for {space_key} is no longer saved");
            };
            direct.relay_token = Some(relay_token.to_owned());
            Ok(())
        })
    }

    /// Forgets one pairing.
    pub(super) fn remove(&mut self, space_key: &str) -> Option<Config> {
        let index = self
            .spaces
            .iter()
            .position(|saved| saved.space_key == space_key)?;
        Some(self.spaces.remove(index))
    }

    /// Forgets one pairing only when it is the Computer named, or any
    /// Computer when none is named, and says whether a record was removed.
    ///
    /// A rollback takes back only what its own transaction wrote: a record
    /// another process replaced under the same key meanwhile stays.
    pub(super) fn remove_if(&mut self, space_key: &str, computer: Option<&str>) -> bool {
        let Some(index) = self
            .spaces
            .iter()
            .position(|saved| saved.space_key == space_key)
        else {
            return false;
        };
        if computer.is_some_and(|computer| computer != self.spaces[index].computer) {
            return false;
        }
        self.spaces.remove(index);

        true
    }

    /// Saves every pairing atomically at one path.
    fn save_to(&self, path: &Path) -> Result<()> {
        let document = Document {
            version: PAIRINGS_VERSION,
            spaces: &self.spaces,
        };
        client::write_private(path, &serde_json::to_vec(&document)?)
    }

    /// Applies one update after re-reading the file, under the machine's lock.
    ///
    /// Pairing can wait minutes for approval. Writing the snapshot loaded
    /// before that wait would drop a pairing or an unpair another process made
    /// meanwhile, so every write re-reads and changes its own record in place.
    pub(super) fn update<R>(mutate: impl FnOnce(&mut Self) -> Result<R>) -> Result<R> {
        Self::update_at(&config_path()?, mutate)
    }

    /// Applies one update at a known path, for tests and path-explicit callers.
    pub(super) fn update_at<R>(
        path: &Path,
        mutate: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<R> {
        let _lock = PairingLock::acquire(path)?;
        let mut saved = Self::load_optional_from(path)?.unwrap_or_default();
        let before = saved.clone();
        let result = mutate(&mut saved)?;
        // An edit that found nothing to change leaves the file as it is.
        if saved != before {
            saved.save_to(path)?;
        }

        Ok(result)
    }
}

/// The file lock that serializes updates to one pairing document.
struct PairingLock {
    /// Holding the descriptor holds the lock; closing it releases the lock.
    _file: std::fs::File,
}

impl PairingLock {
    /// Opens and locks `<path>.lock`, creating it privately when missing.
    fn acquire(path: &Path) -> Result<Self> {
        let lock_path = lock_path(path);
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
            client::restrict(parent, 0o700)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let file = options
            .open(&lock_path)
            .with_context(|| format!("cannot open {}", lock_path.display()))?;
        client::restrict(&lock_path, 0o600)?;
        file.lock()
            .with_context(|| format!("cannot lock {}", lock_path.display()))?;

        Ok(Self { _file: file })
    }
}

impl Drop for PairingLock {
    fn drop(&mut self) {
        // Closing the descriptor would release the lock too; the explicit
        // unlock keeps the intent local to this guard.
        let _ = self._file.unlock();
    }
}

/// Returns the lock file that serializes writes to one pairing document.
fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");

    path.with_file_name(name)
}

/// Pairs this machine with a Space, on this machine or another.
///
/// The ticket normally comes from the file `neha serve` wrote. A Space that
/// started without an Admin writes none; a signed-in CLI asks the Space for one
/// instead. `pairing_code` forces the code flow even for a Space on this
/// machine: a containerized Hosted Space is reached through its proxy, so its
/// local-ticket route refuses this machine. `connect` and `connect_stdin` pair
/// from a one-time token a signed-in User minted with
/// `neha computer pair-token`; the token is read at a hidden prompt or from
/// standard input and never from the command line. The pairing is saved in the
/// configuration directory, and `neha computer run` then serves it.
///
/// When `print_next` is true, prints the follow-up commands to bring the
/// Computer online. Returns `Ok(true)` when the pairing was saved, or
/// `Ok(false)` when the user declined confirmation.
// Each parameter is one `neha computer pair` flag; grouping them would need a
// public options type this module exports through the computer module.
#[allow(clippy::too_many_arguments)]
pub async fn pair(
    space: Option<String>,
    pairing_code: bool,
    connect: bool,
    connect_stdin: bool,
    ticket_file: Option<PathBuf>,
    workspace: Option<PathBuf>,
    yes: bool,
    print_next: bool,
) -> Result<bool> {
    refuse_older_pairing()?;
    let pair_mode = validate_pair_mode(
        space.as_deref(),
        pairing_code,
        connect,
        connect_stdin,
        ticket_file.is_some(),
    )?;

    // A Workspace in a protected directory is refused before anything reaches
    // a Space.
    let config_directory = config_directory()?;
    if let Some(workspace) = workspace.as_deref() {
        let workspace = normalized_workspace_path(workspace)?;
        refuse_workspace_among(&config_directory, &[], &workspace)?;
    }
    let pairings = Pairings::load_optional()?.unwrap_or_default();

    // The explicit Space decides the flow before any ticket is read or any
    // request is made: a Space on another machine pairs through a code, and so
    // does any Space when `--pairing-code` asks for one.
    let explicit_space = match pair_mode {
        PairMode::Code(space_url) => {
            return pair_with_code(
                space_url,
                workspace,
                &config_directory,
                &pairings,
                yes,
                print_next,
            )
            .await;
        }
        PairMode::Token { space_url, source } => {
            return pair_with_connect_input(
                space_url,
                source,
                workspace,
                &config_directory,
                &pairings,
                yes,
                print_next,
            )
            .await;
        }
        PairMode::Local(explicit_space) => explicit_space,
    };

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

    let (workspace, secure_workspace) =
        resolve_pairing_workspace(&pairings, &config_directory, &space_url, workspace)?;
    if !confirm_pairing(&space_url, yes)? {
        println!("Pairing cancelled.");
        return Ok(false);
    }

    let space_key = space_key_for(&space_url)?;
    let workspace = prepare_workspace(&workspace, secure_workspace)?;
    refuse_workspace_among(
        &config_directory,
        &other_workspaces(&pairings, &space_key),
        &workspace,
    )?;

    let ticket = if needs_ticket {
        let credential = credential.as_ref().context(
            "there is no local pairing ticket; run `neha serve` on this machine, or sign in \
             with `neha login`",
        )?;
        client::request_ticket(&space_url, &credential.token)
            .await
            .context("cannot ask the Space for a pairing ticket")?
    } else {
        ticket
    };

    let workspace_text = workspace
        .to_str()
        .context("the working directory path is not valid UTF-8; pairing needs a text path")?;
    // Windows `canonicalize` returns a verbatim `\\?\C:\...` path, which the
    // Space refuses; its drive-letter spelling names the same directory.
    #[cfg(windows)]
    let workspace_text = workspace_text
        .strip_prefix(r"\\?\")
        .unwrap_or(workspace_text);
    let machine = machine_name();
    let paired = client::pair_with_ticket(&space_url, &ticket, &machine, workspace_text)
        .await
        .context("this Computer could not pair with the Space")?;
    let config = Config {
        space_key,
        space_url,
        computer: paired.computer,
        token: paired.credential,
        workspace,
        max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        trust_space_builds: false,
        direct: None,
        bridge: None,
        max_background_processes_pinned: false,
    };
    save_pairing(&config, &config_directory)?;
    println!(
        "Paired Computer {} with {}.",
        config.computer, config.space_url
    );
    if print_next {
        print_next_step(&config.space_url);
    }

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

    Ok(true)
}

/// Which pairing protocol `neha computer pair` uses for its CLI flags.
#[derive(Debug, PartialEq, Eq)]
enum PairMode {
    /// Pair through a pairing code against this normalized Space URL.
    Code(String),
    /// Pair through a one-time pairing token or a direct connect code.
    Token {
        /// The normalized Space URL the token was minted by, when `--space`
        /// named one; a direct connect code names its own Space.
        space_url: Option<String>,
        /// Where the token or code is read from.
        source: TokenInput,
    },
    /// Pair locally against an optional normalized loopback Space URL.
    Local(Option<String>),
}

/// Where `neha computer pair` reads its one-time pairing token from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenInput {
    /// Prompt for the token on a terminal without echoing it.
    Interactive,
    /// Read one line from standard input.
    Stdin,
}

impl TokenInput {
    /// The flag that selected this input, for a refusal message.
    fn flag(self) -> &'static str {
        match self {
            Self::Interactive => "--connect",
            Self::Stdin => "--connect-stdin",
        }
    }
}

/// Returns the Space a one-time pairing token pairs with.
///
/// A direct connect code names its Space itself; only the older one-time
/// pairing token needs `--space`.
fn token_space_url(space_url: Option<String>, source: TokenInput) -> Result<String> {
    space_url.with_context(|| {
        format!(
            "{} needs --space <url> to name the Space it pairs with",
            source.flag()
        )
    })
}

/// Extracts a direct connect code when the pasted input is one.
///
/// Returns `Ok(None)` for a one-time pairing token, and a refusal for input
/// that clearly aimed at a connect code or link but carried none.
fn direct_code_from_input(raw: &str) -> Result<Option<String>> {
    if let Some(text) = crate::direct::extract_connect_code(raw) {
        return Ok(Some(text));
    }
    if raw.starts_with("neha-connect/") || raw.contains("#p2p=") {
        bail!(
            "the pasted connect link does not carry a usable neha-connect/1: code; paste \
             the whole code or link that `neha computer pair-token --direct` printed"
        );
    }
    Ok(None)
}

/// Validates `--space`, `--pairing-code`, `--connect`, `--connect-stdin`, and
/// `--ticket-file` before any ticket file is touched or any Space is contacted.
fn validate_pair_mode(
    space: Option<&str>,
    pairing_code: bool,
    connect: bool,
    connect_stdin: bool,
    has_ticket_file: bool,
) -> Result<PairMode> {
    if connect && connect_stdin {
        bail!(
            "--connect and --connect-stdin are two ways to pass one pairing token; pass only one"
        );
    }
    let token_input = match (connect, connect_stdin) {
        (true, _) => Some((TokenInput::Interactive, "--connect")),
        (_, true) => Some((TokenInput::Stdin, "--connect-stdin")),
        _ => None,
    };
    if let Some((_, flag)) = token_input {
        if pairing_code {
            bail!("{flag} pairs with a one-time pairing token; leave out --pairing-code");
        }
        if has_ticket_file {
            bail!("{flag} pairs with a one-time pairing token; leave out --ticket-file");
        }
    }
    if pairing_code && has_ticket_file {
        bail!("--pairing-code pairs with a code; leave out --ticket-file");
    }
    let explicit_space = space
        .map(normalized_any_space_url)
        .transpose()
        .context("--space is not a usable Space URL")?;
    if let Some((source, _)) = token_input {
        // A direct connect code names its Space; only a one-time pairing
        // token needs `--space`, which the caller checks after reading it.
        return Ok(PairMode::Token {
            space_url: explicit_space,
            source,
        });
    }
    if pairing_code {
        let space_url = explicit_space
            .context("--pairing-code needs --space <url> to name the Space it pairs with")?;
        return Ok(PairMode::Code(space_url));
    }
    if let Some(remote_space) = explicit_space
        .clone()
        .filter(|origin| !is_loopback_space_url(origin))
    {
        if has_ticket_file {
            bail!(
                "--ticket-file pairs with a Space on this machine; leave it out when \
                 --space names another machine"
            );
        }
        return Ok(PairMode::Code(remote_space));
    }
    Ok(PairMode::Local(explicit_space))
}

/// Pairs this machine with a Space through a pairing code.
///
/// The machine starts a pairing and prints a code; a signed-in User approves it
/// on any client, and this machine polls until the Space records its Computer.
/// No local ticket or saved session is involved. The flow serves a Space on
/// another machine and a containerized Hosted Space on this one, whose proxy
/// refuses the local-ticket route.
async fn pair_with_code(
    space_url: String,
    workspace: Option<PathBuf>,
    config_directory: &Path,
    pairings: &Pairings,
    yes: bool,
    print_next: bool,
) -> Result<bool> {
    let (workspace, secure_workspace) =
        resolve_pairing_workspace(pairings, config_directory, &space_url, workspace)?;
    if !confirm_pairing(&space_url, yes)? {
        println!("Pairing cancelled.");
        return Ok(false);
    }

    let space_key = space_key_for(&space_url)?;
    let workspace = prepare_workspace(&workspace, secure_workspace)?;
    refuse_workspace_among(
        config_directory,
        &other_workspaces(pairings, &space_key),
        &workspace,
    )?;
    let workspace_text = workspace
        .to_str()
        .context("the working directory path is not valid UTF-8; pairing needs a text path")?;

    let machine = machine_name();
    let token = client::random_secret();
    let poll_secret = client::random_secret();
    let started = client::start_pairing(&space_url, &machine, workspace_text, &token, &poll_secret)
        .await
        .context("cannot start pairing with the Space")?;
    println!(
        "To pair this Computer, sign in to {space_url} and enter code {} (expires in {} minutes).",
        display_pairing_code(&started.code),
        started.expires_in.div_ceil(60)
    );
    println!("Waiting for approval...");

    let computer = wait_for_remote_approval(&space_url, &started, &poll_secret)
        .await
        .context("cannot poll the pairing")?;
    let config = Config {
        space_key,
        space_url: space_url.clone(),
        computer,
        token,
        workspace,
        max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        trust_space_builds: false,
        direct: None,
        bridge: None,
        max_background_processes_pinned: false,
    };
    save_pairing(&config, config_directory)?;
    println!(
        "Paired Computer {} with {}.",
        config.computer, config.space_url
    );
    if print_next {
        print_next_step(&config.space_url);
    }

    Ok(true)
}

/// Pairs this machine from the text `--connect` or `--connect-stdin` read.
///
/// The text is either a self-hosted direct connect code (or a link carrying
/// one as `#p2p=`) that names its Space itself, or a one-time pairing token
/// minted by `neha computer pair-token`, which needs `--space`.
async fn pair_with_connect_input(
    space_url: Option<String>,
    source: TokenInput,
    workspace: Option<PathBuf>,
    config_directory: &Path,
    pairings: &Pairings,
    yes: bool,
    print_next: bool,
) -> Result<bool> {
    if source == TokenInput::Interactive && !std::io::stdin().is_terminal() {
        bail!(
            "stdin is not a terminal; pass --connect-stdin to read the pairing token or \
             connect code from standard input"
        );
    }
    let raw = read_pairing_input(source)?;
    if let Some(text) = direct_code_from_input(&raw)? {
        return pair_with_direct_code(text, workspace, config_directory, pairings, yes, print_next)
            .await;
    }
    let space_url = token_space_url(space_url, source)?;
    let token = pairing_token_from(&raw)?;
    pair_with_token(
        space_url,
        token,
        workspace,
        config_directory,
        pairings,
        yes,
        print_next,
    )
    .await
}

/// Pairs this machine as a Remote Local Computer with a direct connect code.
///
/// The code names a Space and is redeemed over the P2P transport. The machine
/// generates its credential and request id before its first attempt and keeps
/// them in `pending_direct_pair.json`, so a retry after a lost answer sends
/// the identical pairing frame and receives the Computer the first attempt
/// created instead of creating a second one.
async fn pair_with_direct_code(
    code_text: String,
    workspace: Option<PathBuf>,
    config_directory: &Path,
    pairings: &Pairings,
    yes: bool,
    print_next: bool,
) -> Result<bool> {
    let (code, peer_origin) = direct_computer_code(&code_text)?;
    let (workspace, secure_workspace) =
        resolve_pairing_workspace(pairings, config_directory, &peer_origin, workspace)?;
    if !confirm_pairing(&peer_origin, yes)? {
        println!("Pairing cancelled.");
        return Ok(false);
    }
    let space_key = space_key_for(&peer_origin)?;
    let workspace = prepare_workspace(&workspace, secure_workspace)?;
    refuse_workspace_among(
        config_directory,
        &other_workspaces(pairings, &space_key),
        &workspace,
    )?;
    let workspace_text = workspace
        .to_str()
        .context("the working directory path is not valid UTF-8; pairing needs a text path")?;
    // Windows `canonicalize` returns a verbatim `\\?\C:\...` path, which the
    // Space refuses; its drive-letter spelling names the same directory.
    #[cfg(windows)]
    let workspace_text = workspace_text
        .strip_prefix(r"\\?\")
        .unwrap_or(workspace_text);

    let pending_path = pending_direct_path_in(config_directory);
    let pending = pending_direct_for(
        &pending_path,
        &code_text,
        &peer_origin,
        workspace_text,
        &machine_name(),
    )?;
    let outcome = match crate::direct::pair_with_code(
        &code,
        true,
        &pending.machine,
        Some(pending.credential.clone()),
        Some(pending.request_id.clone()),
        Some(pending.name.clone()),
        Some(pending.workspace.clone()),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(error) => {
            return Err(error.context(format!(
                "the direct pairing did not finish; the pending pairing is kept at {}; run \
                 this command again with the same code to retry",
                pending_path.display()
            )));
        }
    };
    let computer = outcome
        .computer
        .context("the Space did not return the paired Computer")?;
    let direct = outcome.direct;
    if !direct.is_usable() {
        bail!("the Space returned an unusable direct target");
    }
    if direct.peer_origin() != peer_origin {
        bail!("the Space described a different direct endpoint than its connect code");
    }
    let config = Config {
        space_key,
        space_url: peer_origin,
        computer: computer.to_string(),
        token: pending.credential.clone(),
        workspace,
        max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        trust_space_builds: false,
        direct: Some(saved_direct_target(&direct)),
        bridge: None,
        max_background_processes_pinned: false,
    };
    save_pairing(&config, config_directory)?;
    remove_pending(&pending_path);
    println!(
        "Paired Computer {} with {}.",
        config.computer, config.space_url
    );
    if print_next {
        print_next_step(&config.space_url);
    }

    Ok(true)
}

/// Decodes one direct connect code that must pair a Remote Local Computer.
fn direct_computer_code(text: &str) -> Result<(neha_p2p::ConnectCodeV1, String)> {
    let code = neha_p2p::ConnectCodeV1::decode(text)
        .context("the direct connect code is not valid or has expired")?;
    if !code.computer_pair {
        bail!(
            "this direct connect code signs in a device; run `neha login --connect` instead, \
             or mint a Computer code with `neha computer pair-token --direct`"
        );
    }
    let peer_origin = peer_origin_from_code(&code);
    Ok((code, peer_origin))
}

/// Pairs this machine with a Space from a one-time pairing token.
///
/// The token comes from `neha computer pair-token` on a signed-in client. The
/// machine generates its own credential before the first request and keeps
/// both the request id and the credential in `pending_pair.json`, so a retry
/// after a lost answer gets the Computer the first attempt made instead of a
/// second one. The Space's refusals (an invalid or spent token) delete the
/// pending file because retrying cannot succeed; a lost connection or a server
/// error keeps it for a retry with the same request.
async fn pair_with_token(
    space_url: String,
    token: String,
    workspace: Option<PathBuf>,
    config_directory: &Path,
    pairings: &Pairings,
    yes: bool,
    print_next: bool,
) -> Result<bool> {
    let (workspace, secure_workspace) =
        resolve_pairing_workspace(pairings, config_directory, &space_url, workspace)?;
    if !confirm_pairing(&space_url, yes)? {
        println!("Pairing cancelled.");
        return Ok(false);
    }

    let space_key = space_key_for(&space_url)?;
    let workspace = prepare_workspace(&workspace, secure_workspace)?;
    refuse_workspace_among(
        config_directory,
        &other_workspaces(pairings, &space_key),
        &workspace,
    )?;
    let workspace_text = workspace
        .to_str()
        .context("the working directory path is not valid UTF-8; pairing needs a text path")?;
    // Windows `canonicalize` returns a verbatim `\\?\C:\...` path, which the
    // Space refuses; its drive-letter spelling names the same directory.
    #[cfg(windows)]
    let workspace_text = workspace_text
        .strip_prefix(r"\\?\")
        .unwrap_or(workspace_text);

    let pending_path = pending_path_in(config_directory);
    let pending = pending_for(
        &pending_path,
        &space_url,
        &token,
        workspace_text,
        &machine_name(),
    )?;
    let paired = match client::redeem_pair_token(
        &space_url,
        &pending.token,
        &pending.request_id,
        &pending.credential,
        &pending.machine,
        workspace_text,
    )
    .await
    {
        Ok(paired) => paired,
        Err(error) => {
            if let Some(status) = error
                .downcast_ref::<client::PairTokenRefused>()
                .map(|refusal| refusal.status)
            {
                remove_pending(&pending_path);
                return Err(error.context(format!(
                    "the pairing token was refused (HTTP {}); generate a new token with \
                     `neha computer pair-token` and run this command again",
                    status
                )));
            }
            return Err(error.context(format!(
                "cannot redeem the pairing token; the pending pairing is kept at {}; run \
                 this command again with the same token to retry",
                pending_path.display()
            )));
        }
    };
    let config = Config {
        space_key,
        space_url,
        computer: paired.computer,
        token: paired.credential,
        workspace,
        max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        trust_space_builds: false,
        direct: None,
        bridge: None,
        max_background_processes_pinned: false,
    };
    save_pairing(&config, config_directory)?;
    remove_pending(&pending_path);
    println!(
        "Paired Computer {} with {}.",
        config.computer, config.space_url
    );
    if print_next {
        print_next_step(&config.space_url);
    }

    Ok(true)
}

/// Reads one pairing token from the terminal or standard input.
fn read_pairing_input(source: TokenInput) -> Result<String> {
    let raw = match source {
        TokenInput::Interactive => rpassword::prompt_password("Pairing token or connect code: ")
            .context("cannot read the pairing token or connect code")?,
        TokenInput::Stdin => {
            let mut line = String::new();
            let read = std::io::stdin()
                .lock()
                .read_line(&mut line)
                .context("cannot read the pairing token or connect code from standard input")?;
            if read == 0 {
                bail!("no pairing token was provided on standard input (or a connect code)");
            }
            line
        }
    };
    let raw = raw.trim();
    if raw.is_empty() {
        bail!("the pairing token is empty (or a connect code was not provided)");
    }

    Ok(raw.to_owned())
}

/// Cleans and checks one pasted pairing token without echoing it.
fn pairing_token_from(raw: &str) -> Result<String> {
    let token = raw.trim();
    if token.is_empty() {
        bail!("the pairing token is empty");
    }
    if !client::is_pairing_token(token) {
        bail!(
            "the pairing token is not usable; paste the full token that \
             `neha computer pair-token` printed"
        );
    }

    Ok(token.to_owned())
}

/// The file that remembers one unfinished pairing exchange.
const PENDING_PAIR_NAME: &str = "pending_pair.json";

/// The version of the pending pairing document this build reads and writes.
const PENDING_PAIR_VERSION: u64 = 1;

/// One pairing exchange that has not finished.
///
/// It holds the pairing token and the machine's new credential until the
/// exchange completes or the Space refuses the token, so a retry after a lost
/// answer reuses the same request id and credential and the Space returns the
/// Computer it already made.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingPair {
    version: u64,
    space_url: String,
    token: String,
    request_id: String,
    credential: String,
    machine: String,
    workspace: String,
}

impl std::fmt::Debug for PendingPair {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingPair")
            .field("version", &self.version)
            .field("space_url", &self.space_url)
            .field("token", &"<redacted>")
            .field("request_id", &self.request_id)
            .field("credential", &"<redacted>")
            .field("machine", &self.machine)
            .field("workspace", &self.workspace)
            .finish()
    }
}

/// Returns the pending pairing file inside one configuration directory.
fn pending_path_in(config_directory: &Path) -> PathBuf {
    config_directory.join(PENDING_PAIR_NAME)
}

impl PendingPair {
    /// Whether this pending file names the same Space, token, and Workspace.
    fn matches(&self, space_url: &str, token: &str, workspace: &str) -> bool {
        self.space_url == space_url && self.token == token && self.workspace == workspace
    }

    /// Loads one pending pairing, or `None` when there is none or it is unusable.
    ///
    /// A file that does not parse, carries another version, or lacks a usable
    /// request id or credential cannot name an exchange to resume; pairing
    /// replaces it with a fresh one instead of refusing to run.
    fn load_from(path: &Path) -> Result<Option<Self>> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let Ok(pending) = serde_json::from_slice::<Self>(&bytes) else {
            return Ok(None);
        };
        if pending.version != PENDING_PAIR_VERSION
            || !usable_token(&pending.request_id)
            || pending.request_id.len() > 128
            || !client::is_pairing_token(&pending.token)
            || !client::is_pairing_token(&pending.credential)
            || pending.space_url.trim().is_empty()
            || pending.workspace.trim().is_empty()
        {
            return Ok(None);
        }

        Ok(Some(pending))
    }

    /// Saves the pending pairing privately and atomically.
    fn save_to(&self, path: &Path) -> Result<()> {
        client::write_private(path, &serde_json::to_vec(self)?)
    }
}

/// Returns the pending exchange for this pairing, creating and saving one when
/// the saved file names another Space, token, or Workspace.
fn pending_for(
    path: &Path,
    space_url: &str,
    token: &str,
    workspace: &str,
    machine: &str,
) -> Result<PendingPair> {
    if let Some(pending) = PendingPair::load_from(path)?
        && pending.matches(space_url, token, workspace)
    {
        return Ok(pending);
    }
    let pending = PendingPair {
        version: PENDING_PAIR_VERSION,
        space_url: space_url.to_owned(),
        token: token.to_owned(),
        request_id: Id::new().to_string(),
        credential: client::random_secret(),
        machine: machine.to_owned(),
        workspace: workspace.to_owned(),
    };
    pending.save_to(path)?;

    Ok(pending)
}

/// Removes one pending pairing; a missing file is already clean.
fn remove_pending(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!(
            target: "neha::computer",
            event = "computer.pending_pair.cleanup.failed",
            error_message = scrub_error(&error.to_string()).as_str(),
            "cannot delete the pending pairing file"
        ),
    }
}

/// The file that remembers one unfinished direct pairing exchange.
const PENDING_DIRECT_PAIR_NAME: &str = "pending_direct_pair.json";

/// The version of the pending direct pairing document this build reads.
const PENDING_DIRECT_PAIR_VERSION: u64 = 1;

/// The longest connect code text a pending direct record accepts.
const MAX_PENDING_CONNECT_CODE_BYTES: usize = 8 * 1024;

/// One direct pairing exchange that has not finished.
///
/// The Space caches its answer under the one-time code and returns it only for
/// the same pairing frame from the same endpoint. Keeping the machine's
/// credential and request id means a retry after a lost answer sends exactly
/// the same frame and receives the Computer the first attempt created, rather
/// than creating another one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingDirectPair {
    version: u64,
    code: String,
    space_url: String,
    request_id: String,
    credential: String,
    machine: String,
    name: String,
    workspace: String,
}

impl std::fmt::Debug for PendingDirectPair {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingDirectPair")
            .field("version", &self.version)
            .field("code", &"<redacted>")
            .field("space_url", &self.space_url)
            .field("request_id", &self.request_id)
            .field("credential", &"<redacted>")
            .field("machine", &self.machine)
            .field("name", &self.name)
            .field("workspace", &self.workspace)
            .finish()
    }
}

impl PendingDirectPair {
    /// Whether this pending file names the same code, Space, and Workspace.
    fn matches(&self, code: &str, space_url: &str, workspace: &str) -> bool {
        self.code == code && self.space_url == space_url && self.workspace == workspace
    }

    /// Loads one pending direct pairing, or `None` when there is none or it is
    /// unusable.
    ///
    /// A file that does not parse, carries another version, names no usable
    /// Computer connect code, or lacks a usable request id, credential, or
    /// Workspace cannot resume an exchange; the next attempt replaces it
    /// instead of refusing to run.
    fn load_from(path: &Path) -> Result<Option<Self>> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let Ok(pending) = serde_json::from_slice::<Self>(&bytes) else {
            return Ok(None);
        };
        if pending.version != PENDING_DIRECT_PAIR_VERSION
            || pending.code.len() > MAX_PENDING_CONNECT_CODE_BYTES
            || !usable_token(&pending.request_id)
            || pending.request_id.len() > 128
            || !client::is_pairing_token(&pending.credential)
            || pending.machine.trim().is_empty()
            || pending.name.trim().is_empty()
            || pending.workspace.trim().is_empty()
        {
            return Ok(None);
        }
        let Ok(code) = neha_p2p::ConnectCodeV1::decode(&pending.code) else {
            return Ok(None);
        };
        if !code.computer_pair || pending.space_url != peer_origin_from_code(&code) {
            return Ok(None);
        }

        Ok(Some(pending))
    }

    /// Saves the pending direct pairing privately and atomically.
    fn save_to(&self, path: &Path) -> Result<()> {
        client::write_private(path, &serde_json::to_vec(self)?)
    }
}

/// Returns the pending direct pairing file inside one configuration directory.
fn pending_direct_path_in(config_directory: &Path) -> PathBuf {
    config_directory.join(PENDING_DIRECT_PAIR_NAME)
}

/// Returns the pending direct exchange for this attempt, creating and saving
/// one when the saved file names another code, Space, or Workspace.
fn pending_direct_for(
    path: &Path,
    code: &str,
    space_url: &str,
    workspace: &str,
    machine: &str,
) -> Result<PendingDirectPair> {
    if let Some(pending) = PendingDirectPair::load_from(path)?
        && pending.matches(code, space_url, workspace)
    {
        return Ok(pending);
    }
    let pending = PendingDirectPair {
        version: PENDING_DIRECT_PAIR_VERSION,
        code: code.to_owned(),
        space_url: space_url.to_owned(),
        request_id: Id::new().to_string(),
        credential: client::random_secret(),
        machine: machine.to_owned(),
        name: machine.to_owned(),
        workspace: workspace.to_owned(),
    };
    pending.save_to(path)?;

    Ok(pending)
}

/// Records one pairing after re-reading the file under the machine's lock.
///
/// The Workspace is checked against the pairing table as it is now, not the
/// snapshot taken before this pairing waited for approval.
fn save_pairing(config: &Config, config_directory: &Path) -> Result<()> {
    Pairings::update(|saved| save_pairing_into(saved, config, config_directory))
}

/// Records one pairing in an already loaded table, refusing a Workspace the
/// table's other Spaces use.
fn save_pairing_into(saved: &mut Pairings, config: &Config, config_directory: &Path) -> Result<()> {
    // The record being replaced does not conflict with itself, but every other
    // current record is checked against the new Workspace and against each
    // other.
    let mut table: Vec<PathBuf> = other_workspaces(saved, &config.space_key);
    table.push(config.workspace.clone());
    refuse_workspaces(config_directory, &table)?;
    let mut config = config.clone();
    if let Some(previous) = saved
        .spaces()
        .iter()
        .find(|previous| previous.space_key == config.space_key)
    {
        config.trust_space_builds |= previous.trust_space_builds;
    }
    saved.upsert(config);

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
    wait_for_remote_approval_with_sleep(space_url, started, poll_secret, tokio::time::sleep).await
}

async fn wait_for_remote_approval_with_sleep<F, Fut>(
    space_url: &str,
    started: &client::StartedPairing,
    poll_secret: &str,
    mut sleep: F,
) -> Result<String>
where
    F: FnMut(Duration) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let Some(mut budget) = crate::client::PollBudget::new(started.expires_in, started.interval)
    else {
        bail!("the Space announced an unusable pairing lifetime");
    };
    loop {
        let Some(timeout) = budget.request_timeout() else {
            bail!(
                "the pairing code expired before a User approved it; run \
                 `neha computer pair` again"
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
                 `neha computer pair` again"
            ),
            Ok(Err(_)) => {
                // The poll body comes from the Space and can reflect the
                // token; retry with a local status only.
                eprintln!("warning: a pairing poll failed; retrying");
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
        sleep(wait).await;
    }
}

/// One edit the desktop shell asks the CLI to apply under the pairing lock.
pub(super) enum PairingUpdate {
    /// Create or replace one Space's record.
    Upsert {
        space_key: String,
        space_url: String,
        computer: String,
        token: String,
        workspace: PathBuf,
    },
    /// Point one saved record at the origin a restarted Local Space serves.
    Refresh {
        space_key: String,
        space_url: String,
    },
    /// Move one old loopback Local Space record onto its stable key.
    Migrate {
        space_key: String,
        space_url: String,
        from_key: String,
        workspace: PathBuf,
    },
    /// Forget one Space's record, and only when it names the Computer given.
    RemoveIf {
        space_key: String,
        computer: Option<String>,
    },
}

/// Applies one desktop pairing edit under the machine's pairing lock.
///
/// The shell keeps the pairing token and Computer id in memory while a Space
/// approves the code; this command is the only writer, so a concurrent CLI
/// `computer pair` and a desktop edit cannot overwrite each other's records.
pub(super) fn apply_pairing_update(update: PairingUpdate) -> Result<bool> {
    apply_pairing_update_at(&config_path()?, &config_directory()?, update)
}

/// Applies one update at a known table and configuration directory for tests.
fn apply_pairing_update_at(
    path: &Path,
    config_directory: &Path,
    update: PairingUpdate,
) -> Result<bool> {
    match update {
        PairingUpdate::Upsert {
            space_key,
            space_url,
            computer,
            token,
            workspace,
        } => {
            let computer = computer
                .parse::<Id>()
                .context("the pairing has no usable Computer identifier")?;
            if !usable_token(&token) {
                bail!("the pairing token is empty or carries surrounding whitespace");
            }
            if let Err(error) = recorded_workspace_path(&workspace) {
                bail!("the pairing working directory is not usable: {error}");
            }
            let expected_key = space_key.clone();
            let config = normalized(Config {
                space_key,
                space_url,
                computer: computer.to_string(),
                token,
                workspace,
                max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
                trust_space_builds: false,
                direct: None,
                bridge: None,
                max_background_processes_pinned: false,
            })?;
            if config.space_key != expected_key {
                bail!("the Space key does not match the Space URL");
            }
            Pairings::update_at(path, |saved| {
                save_pairing_into(saved, &config, config_directory)
            })?;

            Ok(true)
        }
        PairingUpdate::Refresh {
            space_key,
            space_url,
        } => {
            let url = normalized_any_space_url(&space_url)?;
            let key = space_key_for(&url)?;
            if key != space_key {
                bail!("the Space key does not match the Space URL");
            }
            Pairings::update_at(path, |saved| {
                let config = saved
                    .spaces
                    .iter_mut()
                    .find(|saved| saved.space_key == key)
                    .with_context(|| {
                        format!("no Local Computer pairing for {key}; run `neha computer pair`")
                    })?;
                config.space_url = url;
                validate_pairing_workspaces(saved, config_directory)?;

                Ok(())
            })?;

            Ok(true)
        }
        PairingUpdate::Migrate {
            space_key,
            space_url,
            from_key,
            workspace,
        } => {
            let url = normalized_any_space_url(&space_url)?;
            let key = space_key_for(&url)?;
            if key != space_key {
                bail!("the Space key does not match the Space URL");
            }
            Pairings::update_at(path, |saved| {
                if saved.spaces.iter().any(|saved| saved.space_key == key) {
                    return Ok(false);
                }
                let Some(config) = saved
                    .spaces
                    .iter_mut()
                    .find(|saved| saved.space_key == from_key && saved.workspace == workspace)
                else {
                    return Ok(false);
                };
                if !is_loopback_space_url(&config.space_url) {
                    return Ok(false);
                }
                config.space_key = key;
                config.space_url = url;
                validate_pairing_workspaces(saved, config_directory)?;

                Ok(true)
            })
        }
        PairingUpdate::RemoveIf {
            space_key,
            computer,
        } => Pairings::update_at(path, |saved| {
            Ok(saved.remove_if(&space_key, computer.as_deref()))
        }),
    }
}

/// Checks every Workspace in one table against the configuration root and each
/// other, after a URL-only edit reused the table it found under the lock.
fn validate_pairing_workspaces(saved: &Pairings, config_directory: &Path) -> Result<()> {
    let workspaces: Vec<PathBuf> = saved
        .spaces
        .iter()
        .map(|saved| saved.workspace.clone())
        .collect();
    refuse_workspaces(config_directory, &workspaces)
}

/// The longest machine name a Computer reports.
const MACHINE_NAME_LIMIT: usize = 64;

/// The name a Computer reports when it has no usable name of its own.
const DEFAULT_MACHINE_NAME: &str = "Computer";

/// Returns the name this machine reports to a remote Space.
///
/// The pairing names the Computer in the record, so the User sees the machine
/// name rather than a generic one: macOS reports the Computer Name from System
/// Settings, and every platform falls back to the OS hostname. The value is
/// bounded and control-free because it reaches a terminal and the record.
pub(crate) fn machine_name() -> String {
    detected_machine_name().unwrap_or_else(|| DEFAULT_MACHINE_NAME.to_owned())
}

/// Returns this machine's usable name, or `None` when the platform has none.
///
/// A Local Space takes this as its default name: it is the name the User gave
/// the computer, not a placeholder, so a broken or generic name leaves the
/// caller free to fall back instead of naming the Space `"Computer"`.
pub(crate) fn detected_machine_name() -> Option<String> {
    let computer_name = macos_computer_name();
    let host_name = sysinfo::System::host_name().ok();

    detected_machine_name_from(computer_name.as_deref(), host_name.as_deref())
}

/// Picks the first usable of the platform's names and cleans it.
///
/// A blank or control-only Computer Name is not a name; the hostname still
/// tells the User which machine paired.
fn detected_machine_name_from(
    computer_name: Option<&str>,
    host_name: Option<&str>,
) -> Option<String> {
    [computer_name, host_name]
        .into_iter()
        .flatten()
        .find_map(clean_machine_name)
}

/// Cleans one raw machine name; `None` when nothing usable is left.
///
/// Control characters are dropped because the name reaches a terminal, a
/// trailing `.local` is the mDNS suffix of an OS hostname rather than part of
/// the machine's name, and the result is bounded in characters, not bytes, so
/// it never splits a multi-byte name.
fn clean_machine_name(raw: &str) -> Option<String> {
    let filtered: String = raw
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let trimmed = filtered.trim();
    let name = trimmed.strip_suffix(".local").unwrap_or(trimmed).trim_end();
    if name.is_empty() {
        return None;
    }
    let bounded: String = name.chars().take(MACHINE_NAME_LIMIT).collect();

    Some(bounded.trim_end().to_owned())
}

/// Returns the User's Computer Name on macOS, the name System Settings shows.
///
/// A missing, failing, or slow `/usr/sbin/scutil` yields `None` so the caller
/// silently falls back to the hostname.
#[cfg(target_os = "macos")]
fn macos_computer_name() -> Option<String> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut child = Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut output = String::new();
    child.stdout.take()?.read_to_string(&mut output).ok()?;

    Some(output)
}

/// Returns the User's Computer Name on platforms that keep none apart from
/// the hostname.
#[cfg(not(target_os = "macos"))]
fn macos_computer_name() -> Option<String> {
    None
}

/// Prints the command that starts serving this Computer after a pairing.
///
/// The hint is static: on Linux it names both installing and restarting the
/// service, leaving whether one is already installed to `service restart`.
/// Reading a systemd unit to decide would put the hint in charge of state it
/// does not own.
fn print_next_step(space_url: &str) {
    println!("{}", next_step(space_url, cfg!(target_os = "linux")));
}

/// Returns the next-step line for one platform.
fn next_step(space_url: &str, linux: bool) -> String {
    if linux {
        format!(
            "Next: run `neha computer service install --space {space_url}` (or \
             `neha computer service restart` if already installed), or \
             `neha computer run --space {space_url}`."
        )
    } else {
        format!("Next: run `neha computer run --space {space_url}`.")
    }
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
mod machine_name_tests {
    use super::{clean_machine_name, detected_machine_name_from, next_step};

    #[test]
    fn a_detected_machine_name_prefers_the_computer_name_and_falls_back_to_the_hostname() {
        assert_eq!(
            detected_machine_name_from(Some("Ada's MacBook Pro"), Some("ada-mbp.local")),
            Some("Ada's MacBook Pro".to_owned())
        );
        assert_eq!(
            detected_machine_name_from(None, Some("ada-mbp.local")),
            Some("ada-mbp".to_owned())
        );
        assert_eq!(
            detected_machine_name_from(Some(" \t\n "), Some("ada-mbp.local")),
            Some("ada-mbp".to_owned()),
            "a blank Computer Name is not a name"
        );
        assert_eq!(
            detected_machine_name_from(Some("\u{0}\u{1b}\u{7f}"), None),
            None,
            "a control-only Computer Name is not a name"
        );
        assert_eq!(detected_machine_name_from(None, None), None);
    }

    #[test]
    fn a_machine_name_is_control_free_bounded_and_never_blank() {
        assert_eq!(clean_machine_name("  plu\nto\t").as_deref(), Some("pluto"));
        assert_eq!(clean_machine_name("pluto.local").as_deref(), Some("pluto"));
        assert_eq!(clean_machine_name("pluto.local ").as_deref(), Some("pluto"));
        assert_eq!(clean_machine_name(".local"), None);
        assert_eq!(clean_machine_name("   "), None);
        let name = clean_machine_name(&"機".repeat(100)).unwrap();
        assert_eq!(name.chars().count(), 64);
        assert_eq!(clean_machine_name(&"a".repeat(100)).unwrap().len(), 64);
    }

    #[test]
    fn the_next_step_offers_the_service_only_on_linux() {
        let url = "https://neha.example.com";
        assert_eq!(
            next_step(url, true),
            "Next: run `neha computer service install --space https://neha.example.com` \
             (or `neha computer service restart` if already installed), or \
             `neha computer run --space https://neha.example.com`."
        );
        assert_eq!(
            next_step(url, false),
            "Next: run `neha computer run --space https://neha.example.com`."
        );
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

#[cfg(test)]
mod denied_path_tests {
    use super::{denied_paths_for, resolved_path};

    /// The daemon's deny list treats NEHA_HOME like its other configuration
    /// roots: a missing home resolves its existing prefix lexically, and a
    /// symlinked home resolves to the directory the runtime will compare.
    #[test]
    fn denied_paths_resolve_neha_home_even_when_missing() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("neha-home").join("private");
        let credential = root.path().join("credential.json");
        let denied = denied_paths_for(None, credential.clone(), None, Some(missing.clone()));
        assert!(denied.contains(&resolved_path(&credential)));
        assert!(
            denied.contains(&resolved_path(&missing)),
            "the missing NEHA_HOME keeps its resolved path: {denied:?}"
        );
        assert!(
            denied
                .iter()
                .any(|path| path.ends_with("neha-home/private")),
            "a directory created later is covered: {denied:?}"
        );

        #[cfg(unix)]
        {
            let existing = root.path().join("existing-home");
            std::fs::create_dir(&existing).unwrap();
            let link = root.path().join("neha-home-link");
            std::os::unix::fs::symlink(&existing, &link).unwrap();
            let denied = denied_paths_for(None, credential, None, Some(link.clone()));
            let canonical = std::fs::canonicalize(&existing).unwrap();
            assert!(
                denied.contains(&canonical),
                "a symlinked NEHA_HOME resolves to its real directory: {denied:?}"
            );
            assert!(
                !denied.contains(&link),
                "the symlink spelling is not kept beside its target: {denied:?}"
            );
        }
        #[cfg(not(unix))]
        let _ = credential;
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

/// Returns the path of the saved pairing.
pub(super) fn config_path() -> Result<PathBuf> {
    Ok(config_path_in(&config_directory()?))
}

/// Returns the saved pairing path inside one configuration directory.
pub(super) fn config_path_in(directory: &Path) -> PathBuf {
    directory.join("computer.json")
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
pub(super) fn refuse_older_pairing() -> Result<()> {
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

/// Returns this machine user's home from the platform's variable.
#[cfg(windows)]
fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

/// Returns this machine user's home from the platform's variable.
#[cfg(not(windows))]
fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Returns the Workspace root a Space gets when pairing names none.
///
/// A Local Space, whose key is a loopback origin, gets `~/.neha/local`. When
/// another saved pairing already holds a root that overlaps it, the new Local
/// Space gets `~/.neha/local-<digest>` instead. Every other Space gets
/// `~/.neha/<space-slug>`, whose slug always carries a digest and so never
/// equals `local`.
pub(super) fn space_workspace_from(user_home: Option<PathBuf>, space_key: &str) -> Result<PathBuf> {
    space_workspace_among(user_home, space_key, &[])
}

/// Returns the default Workspace root for `space_key`, avoiding `others`.
fn space_workspace_among(
    user_home: Option<PathBuf>,
    space_key: &str,
    others: &[PathBuf],
) -> Result<PathBuf> {
    let Some(user_home) = user_home else {
        bail!(
            "the user home is not set; pass --working-dir to choose where the Bot working \
             directories live"
        );
    };
    let root = user_home.join(".neha");
    if is_loopback_space_url(space_key) {
        let local = root.join("local");
        let occupied = others
            .iter()
            .any(|other| refuse_workspace_pair(&local, other).is_err());
        if occupied {
            return Ok(root.join(format!("local-{}", short_digest(space_key))));
        }
        return Ok(local);
    }

    Ok(root.join(workspace_slug(space_key)))
}

/// Chooses the Workspace a pairing will serve, refusing an overlap.
///
/// A Space paired again keeps the Workspace it already saved unless the User
/// names another one; a Space paired for the first time gets its own root
/// under `~/.neha` (see [`space_workspace_from`]). The returned flag says
/// whether the directory is a fresh private root that needs mode 0700.
fn resolve_pairing_workspace(
    pairings: &Pairings,
    config_directory: &Path,
    space_url: &str,
    workspace: Option<PathBuf>,
) -> Result<(PathBuf, bool)> {
    resolve_pairing_workspace_with_home(
        pairings,
        config_directory,
        space_url,
        workspace,
        user_home(),
    )
}

/// Chooses the Workspace a pairing will serve with a known user home, for the
/// unit tests.
fn resolve_pairing_workspace_with_home(
    pairings: &Pairings,
    config_directory: &Path,
    space_url: &str,
    workspace: Option<PathBuf>,
    user_home: Option<PathBuf>,
) -> Result<(PathBuf, bool)> {
    let space_key = space_key_for(space_url)?;
    let saved = pairings
        .spaces
        .iter()
        .find(|saved| saved.space_key == space_key);
    let others = other_workspaces(pairings, &space_key);
    let (workspace, secure) = match (workspace, saved) {
        (Some(workspace), _) => (normalized_workspace_path(&workspace)?, false),
        (None, Some(saved)) => (recorded_workspace_path(&saved.workspace)?, false),
        (None, None) if others.is_empty() => (space_workspace_from(user_home, &space_key)?, true),
        (None, None) => (space_workspace_among(user_home, &space_key, &others)?, true),
    };
    refuse_workspace_among(config_directory, &others, &workspace)?;

    Ok((workspace, secure))
}

/// Returns every saved Workspace except the one for `space_key`.
fn other_workspaces(pairings: &Pairings, space_key: &str) -> Vec<PathBuf> {
    pairings
        .spaces
        .iter()
        .filter(|saved| saved.space_key != space_key)
        .map(|saved| saved.workspace.clone())
        .collect()
}

/// Creates and resolves a Workspace root a pairing will serve.
fn prepare_workspace(workspace: &Path, secure: bool) -> Result<PathBuf> {
    let workspace = recorded_workspace_path(workspace)?;
    std::fs::create_dir_all(&workspace)
        .with_context(|| format!("cannot create {}", workspace.display()))?;
    if secure {
        client::restrict(&workspace, 0o700)?;
    }
    std::fs::canonicalize(&workspace)
        .map(|path| workspace_spelling(&path))
        .with_context(|| format!("cannot resolve {}", workspace.display()))
}

/// Returns the drive-letter or POSIX spelling of a canonical Workspace path.
///
/// Windows `canonicalize` returns a verbatim `\\?\C:\...` path; the saved
/// pairing, the Space, and Settings all use the ordinary spelling of the same
/// directory.
fn workspace_spelling(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix("\\\\?\\UNC\\") {
        PathBuf::from(format!("\\\\{rest}"))
    } else if let Some(rest) = text.strip_prefix("\\\\?\\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Normalizes and checks a Workspace spelling before it is created or served.
///
/// The path style is inferred from the spelling; a Windows verbatim
/// `\\?\C:\...` path is folded to its drive-letter form first. A UNC or
/// device path, a filesystem root, a relative path, or `..` is refused with a
/// sentence naming the Workspace.
pub(super) fn normalized_workspace_path(workspace: &Path) -> Result<PathBuf> {
    let spelling = workspace_spelling(workspace);
    let text = spelling.to_str().context(
        "the working directory path is not valid UTF-8; choose a path this machine can name",
    )?;
    let style = neha::folder::workspace_path_style(text);
    let normalized = neha::folder::normalize_workspace_for(text, style)
        .map_err(|error| anyhow::anyhow!("the working directory {text} {}", error.reason()))?;

    Ok(PathBuf::from(normalized))
}

/// Validates a Workspace spelling already recorded on disk or sent by a
/// client, without trimming or rewriting its components.
///
/// A POSIX path may end in a space, so this check never trims. Only a Windows
/// verbatim `\\?\` prefix is folded to its drive-letter spelling, which is
/// returned unchanged otherwise. UNC or device paths, roots, relative paths,
/// `..`, control characters, and unsafe Windows components are refused.
pub(super) fn recorded_workspace_path(workspace: &Path) -> Result<PathBuf> {
    let spelling = workspace_spelling(workspace);
    let text = spelling.to_str().context(
        "the working directory path is not valid UTF-8; choose a path this machine can name",
    )?;
    let style = neha::folder::workspace_path_style(text);
    neha::folder::normalize_recorded_workspace_for(text, style)
        .map_err(|error| anyhow::anyhow!("the working directory {text} {}", error.reason()))?;

    Ok(spelling)
}

/// Returns a stable, readable, filesystem-safe directory name for one Space.
///
/// The scheme is stripped from the readable part, which keeps a path
/// recognizable. The SHA-256 digest of the whole key keeps two Spaces whose
/// readable parts collide in separate directories, and always follows the
/// readable part, so a slug never equals `local`.
///
/// The desktop shell's `workspaceSlug` keeps this exact algorithm:
/// strip a leading `http://` or `https://` (ASCII case-insensitive), keep
/// ASCII letters and digits lowercased with every other run folded to one `-`
/// and no leading `-`, truncate to 40 characters, trim trailing `-`, then
/// append `-<digest>`; an empty readable part uses `space` as its prefix.
fn workspace_slug(space_key: &str) -> String {
    let readable_source = strip_url_scheme(space_key);
    let mut readable = String::new();
    let mut separator = false;
    for character in readable_source.chars() {
        if character.is_ascii_alphanumeric() {
            if separator && !readable.is_empty() {
                readable.push('-');
            }
            separator = false;
            readable.push(character.to_ascii_lowercase());
        } else {
            separator = true;
        }
    }
    readable.truncate(40);
    let readable = readable.trim_end_matches('-');
    let digest = short_digest(space_key);
    if readable.is_empty() {
        format!("space-{digest}")
    } else {
        format!("{readable}-{digest}")
    }
}

/// Strips a leading URL scheme from a Space key for the readable slug part.
fn strip_url_scheme(space_key: &str) -> &str {
    for scheme in ["https://", "http://"] {
        if space_key
            .as_bytes()
            .get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme.as_bytes()))
        {
            return &space_key[scheme.len()..];
        }
    }

    space_key
}

/// Returns the first eight bytes of SHA-256 as sixteen lowercase hex digits.
fn short_digest(space_key: &str) -> String {
    Sha256::digest(space_key.as_bytes())
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Persists one Space's new Workspace in the pairing table and returns the
/// canonical directory it names.
///
/// The daemon calls this while handling a working-directory change. The
/// candidate is checked against every other Space's Workspace and the
/// configuration directory, then saved atomically under the pairing lock. A
/// Space that is not paired is refused.
pub(super) fn persist_workspace(space_key: &str, candidate: &Path) -> Result<PathBuf> {
    persist_workspace_at(&config_path()?, &config_directory()?, space_key, candidate)
}

/// Persists one Space's background-process limit in a known pairing table.
///
/// The write re-reads the table under the machine's pairing lock, so a
/// concurrent pairing edit for another Space survives. A Space that is not
/// paired is refused; a value equal to the default serializes as an omitted
/// field, returning the record to its default shape.
pub(super) fn persist_max_background_processes_at(
    config_path: &Path,
    space_key: &str,
    limit: usize,
) -> Result<()> {
    Pairings::update_at(config_path, |saved| {
        let Some(record) = saved
            .spaces
            .iter_mut()
            .find(|saved| saved.space_key == space_key)
        else {
            bail!("no Local Computer pairing matches {space_key}; run `neha computer pair` first");
        };
        record.max_background_processes = limit;
        Ok(())
    })
}

/// Persists one Space's Workspace in a known pairing table, for the daemon
/// hook and the unit tests.
fn persist_workspace_at(
    config_path: &Path,
    config_directory: &Path,
    space_key: &str,
    candidate: &Path,
) -> Result<PathBuf> {
    let canonical = workspace_spelling(
        &std::fs::canonicalize(candidate)
            .with_context(|| format!("cannot resolve {}", candidate.display()))?,
    );
    Pairings::update_at(config_path, |saved| {
        let Some(index) = saved
            .spaces
            .iter()
            .position(|saved| saved.space_key == space_key)
        else {
            bail!("no Local Computer pairing matches {space_key}; run `neha computer pair` first");
        };
        let others: Vec<PathBuf> = saved
            .spaces
            .iter()
            .enumerate()
            .filter(|(position, _)| *position != index)
            .map(|(_, saved)| saved.workspace.clone())
            .collect();
        refuse_workspace_among(config_directory, &others, &canonical)?;
        saved.spaces[index].workspace = canonical.clone();

        Ok(())
    })?;

    Ok(canonical)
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

/// Returns the Space home this process's environment names, if any.
fn neha_home_root() -> Option<PathBuf> {
    std::env::var_os("NEHA_HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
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
    let candidates = private_candidates(config_directory, standard_config, credential)?;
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

/// The candidate directories the hidden-root resolution starts from.
fn private_candidates(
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
    Ok(candidates)
}

/// Returns the files the file tools must refuse even when they appear later.
///
/// These are the daemon configuration, the CLI session credential, and the
/// per-Space ticket directory, plus a shared Space's `NEHA_HOME` directory.
/// The sandbox hides the configuration directories; the file tools run with
/// the machine user's rights, so they get the paths themselves, existing or
/// not.
pub(super) fn denied_paths() -> Result<Vec<PathBuf>> {
    Ok(denied_paths_for(
        config_path().ok(),
        credential_path()?,
        standard_config_from_env(),
        neha_home_root(),
    ))
}

/// Returns the deny list for known paths plus a Space's `NEHA_HOME`, when
/// this daemon shares its environment with a Space.
///
/// `NEHA_HOME` holds the Space's record, secrets, and tickets. It is denied so
/// the runtime file tools protect it; choosing a Workspace inside it is
/// separately refused by the protected-root checks. The path is resolved even
/// when missing, so a directory created later is covered.
pub(super) fn denied_paths_for(
    config_path: Option<PathBuf>,
    credential_path: PathBuf,
    standard_config: Option<PathBuf>,
    neha_home: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut paths = denied_paths_from(config_path, credential_path, standard_config);
    if let Some(home) = neha_home {
        let home = resolved_path(&home);
        if !paths.contains(&home) {
            paths.push(home);
        }
    }
    paths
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

/// One directory a Workspace may neither sit inside nor contain, and the
/// words a refusal uses for it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ProtectedRoot {
    path: PathBuf,
    label: &'static str,
}

/// Refuses a Workspace and the configuration directory that contains each
/// other.
///
/// The configuration directory is a protected root, and a Bot's write root may
/// neither hold it nor sit inside it. Both paths are resolved, so a symlink
/// between them cannot make the check miss; the parts that do not exist yet
/// are compared lexically.
pub(super) fn refuse_workspace(config_directory: &Path, workspace: &Path) -> Result<()> {
    let directory = resolved_path(config_directory);
    let workspace = resolved_path(workspace);
    refuse_workspace_paths(&directory, &workspace, host_path_style())
}

/// Returns the path style this machine's resolved paths are compared in.
fn host_path_style() -> neha::folder::PathStyle {
    if cfg!(windows) {
        neha::folder::PathStyle::Windows
    } else {
        neha::folder::PathStyle::Posix
    }
}

/// Folds a resolved path into the spelling a Windows comparison uses.
fn windows_comparison_text(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text
        .strip_prefix("\\\\?\\UNC\\")
        .map(|rest| format!("\\\\{rest}"))
        .or_else(|| text.strip_prefix("\\\\?\\").map(ToOwned::to_owned))
        .unwrap_or_else(|| text.into_owned());
    neha::folder::lexical_for(&text, neha::folder::PathStyle::Windows)
}

/// Refuses two resolved paths that are the same directory or nest each other.
///
/// Windows names the same directory whatever the letter case, so its
/// comparison folds ASCII case and the verbatim `\\?\` prefix canonical paths
/// carry; a POSIX comparison stays exact.
fn refuse_workspace_paths(
    directory: &Path,
    workspace: &Path,
    style: neha::folder::PathStyle,
) -> Result<()> {
    refuse_containment(
        workspace,
        directory,
        "the Computer's configuration directory",
        style,
    )
}

/// Refuses a Workspace that is the same directory as, inside, or containing
/// one directory Neha protects.
fn refuse_containment(
    workspace: &Path,
    protected: &Path,
    label: &str,
    style: neha::folder::PathStyle,
) -> Result<()> {
    let (inside, contains) = match style {
        neha::folder::PathStyle::Posix => (
            workspace.starts_with(protected),
            protected.starts_with(workspace),
        ),
        neha::folder::PathStyle::Windows => {
            let protected = windows_comparison_text(protected);
            let workspace = windows_comparison_text(workspace);
            (
                neha::folder::path_is_within(
                    &workspace,
                    &protected,
                    neha::folder::PathStyle::Windows,
                ),
                neha::folder::path_is_within(
                    &protected,
                    &workspace,
                    neha::folder::PathStyle::Windows,
                ),
            )
        }
    };
    if inside {
        bail!(
            "the working directory {} is inside {label} {}; choose a working directory \
             outside it",
            workspace.display(),
            protected.display()
        );
    }
    if contains {
        bail!(
            "{label} {} is inside the working directory {}; choose a working directory \
             that does not contain it",
            protected.display(),
            workspace.display()
        );
    }

    Ok(())
}

/// Returns the directories this machine protects from being a Workspace or
/// inside one.
///
/// The Computer configuration directory, the standard Neha configuration
/// directory, the session credential's directory, and the Space's own data
/// directory (`NEHA_HOME`) are resolved from the environment without creating
/// anything. `hidden` and `denied` are the roots a daemon resolved at startup;
/// they are added so the daemon guards with the exact set it hands its
/// channels. Default Workspaces under `~/.neha` stay outside these roots
/// unless the User points one of them there.
fn protected_roots(
    config_directory: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
) -> Vec<ProtectedRoot> {
    let credential = credential_path().ok();
    protected_roots_for(
        config_directory,
        standard_config_from_env(),
        credential.as_deref(),
        neha_home_root(),
        hidden,
        denied,
    )
}

/// Returns the protected roots from known inputs, before they are resolved.
///
/// The distinct inputs let the tests name a Space data directory and a
/// configuration directory without touching the process environment.
fn protected_roots_for(
    config_directory: &Path,
    standard_config: Option<PathBuf>,
    credential: Option<&Path>,
    neha_home: Option<PathBuf>,
    hidden: &[PathBuf],
    denied: &[PathBuf],
) -> Vec<ProtectedRoot> {
    let mut roots = Vec::new();
    push_protected_root(
        &mut roots,
        config_directory.to_path_buf(),
        "the Computer's configuration directory",
    );
    if let Some(directory) = standard_config {
        push_protected_root(&mut roots, directory, "the Neha configuration directory");
    }
    if let Some(parent) = credential
        .and_then(|credential| credential.parent().map(Path::to_path_buf))
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        push_protected_root(&mut roots, parent, "the Neha credential directory");
    }
    if let Some(home) = neha_home {
        push_protected_root(&mut roots, home, "the Space's data directory");
    }
    for root in hidden {
        push_protected_root(&mut roots, root.clone(), "a directory Neha protects");
    }
    for root in denied {
        push_protected_root(&mut roots, root.clone(), "a path Neha protects");
    }

    roots
}

/// Adds one protected root unless its resolved path is already present.
fn push_protected_root(roots: &mut Vec<ProtectedRoot>, path: PathBuf, label: &'static str) {
    let resolved = resolved_path(&path);
    if !roots.iter().any(|root| root.path == resolved) {
        roots.push(ProtectedRoot {
            path: resolved,
            label,
        });
    }
}

/// Refuses one Workspace against `protected` and every other Space's
/// Workspace.
fn refuse_protected_workspace_against(
    protected: &[ProtectedRoot],
    workspace: &Path,
    others: &[PathBuf],
) -> Result<()> {
    let workspace = recorded_workspace_path(workspace)?;
    let workspace = resolved_path(&workspace);
    for root in protected {
        refuse_containment(&workspace, &root.path, root.label, host_path_style())?;
    }
    for other in others {
        refuse_workspace_pair(&workspace, other)?;
    }

    Ok(())
}

/// Refuses a Workspace that overlaps any protected directory or another
/// Space's Workspace, resolving the protected directories from the
/// environment.
pub(super) fn refuse_protected_workspace(workspace: &Path, others: &[PathBuf]) -> Result<()> {
    let config_directory = config_directory()?;
    refuse_protected_workspace_in(&config_directory, workspace, others)
}

/// Refuses a Workspace against the protected directories for one
/// configuration directory.
pub(super) fn refuse_protected_workspace_in(
    config_directory: &Path,
    workspace: &Path,
    others: &[PathBuf],
) -> Result<()> {
    let workspace = recorded_workspace_path(workspace)?;
    // The Computer's configuration directory is reported first, with its own
    // words, as it always has been.
    refuse_workspace(config_directory, &workspace)?;
    let protected = protected_roots(config_directory, &[], &[]);
    refuse_protected_workspace_against(&protected, &workspace, others)
}

/// Refuses a Workspace that overlaps any protected directory or any of
/// `others`.
pub(super) fn refuse_workspace_among(
    config_directory: &Path,
    others: &[PathBuf],
    workspace: &Path,
) -> Result<()> {
    refuse_protected_workspace_in(config_directory, workspace, others)
}

/// Refuses two Spaces whose Workspaces are the same directory or nest one
/// inside the other.
///
/// Both paths are resolved and compared by path segment, so a sibling whose
/// name merely starts with another root's name is not inside it.
fn refuse_workspace_pair(left: &Path, right: &Path) -> Result<()> {
    let left = resolved_path(left);
    let right = resolved_path(right);
    let (same, left_inside, right_inside) = match host_path_style() {
        neha::folder::PathStyle::Posix => (
            left == right,
            left.starts_with(&right),
            right.starts_with(&left),
        ),
        neha::folder::PathStyle::Windows => {
            let left_text = windows_comparison_text(&left);
            let right_text = windows_comparison_text(&right);
            (
                neha::folder::paths_equal(
                    &left_text,
                    &right_text,
                    neha::folder::PathStyle::Windows,
                ),
                neha::folder::path_is_within(
                    &left_text,
                    &right_text,
                    neha::folder::PathStyle::Windows,
                ),
                neha::folder::path_is_within(
                    &right_text,
                    &left_text,
                    neha::folder::PathStyle::Windows,
                ),
            )
        }
    };
    if same {
        bail!(
            "the working directory {} is used by more than one Space; give each Space its \
             own --working-dir",
            left.display()
        );
    }
    if left_inside {
        bail!(
            "the working directory {} is inside another Space's working directory {}; give \
             each Space its own --working-dir",
            left.display(),
            right.display()
        );
    }
    if right_inside {
        bail!(
            "the working directory {} contains another Space's working directory {}; give \
             each Space its own --working-dir",
            left.display(),
            right.display()
        );
    }

    Ok(())
}

/// Refuses Workspaces that overlap a protected directory or each other.
pub(super) fn refuse_workspaces(config_directory: &Path, workspaces: &[PathBuf]) -> Result<()> {
    refuse_protected_workspaces(config_directory, &[], &[], workspaces)
}

/// Refuses Workspaces that overlap the daemon's hidden or denied roots, any
/// other protected directory, or each other.
pub(super) fn refuse_protected_workspaces(
    config_directory: &Path,
    hidden: &[PathBuf],
    denied: &[PathBuf],
    workspaces: &[PathBuf],
) -> Result<()> {
    let protected = protected_roots(config_directory, hidden, denied);
    for workspace in workspaces {
        refuse_protected_workspace_against(&protected, workspace, &[])?;
    }
    for (index, workspace) in workspaces.iter().enumerate() {
        for other in &workspaces[index + 1..] {
            refuse_workspace_pair(workspace, other)?;
        }
    }

    Ok(())
}

/// Refuses Workspaces a Linux service install would serve.
///
/// The service may run as another account, so the target account's standard
/// configuration directory is protected besides this process's own protected
/// roots.
#[cfg(target_os = "linux")]
pub(super) fn refuse_service_workspaces(
    config_directory: &Path,
    user_home: Option<&Path>,
    workspaces: &[PathBuf],
) -> Result<()> {
    let mut protected = protected_roots(config_directory, &[], &[]);
    if let Some(home) = user_home
        && let Some(standard) = standard_config_directory(None, Some(home.to_path_buf()))
    {
        push_protected_root(&mut protected, standard, "the Neha configuration directory");
    }
    for workspace in workspaces {
        refuse_protected_workspace_against(&protected, workspace, &[])?;
    }
    for (index, workspace) in workspaces.iter().enumerate() {
        for other in &workspaces[index + 1..] {
            refuse_workspace_pair(workspace, other)?;
        }
    }

    Ok(())
}

/// Resolves a path through the symlinks of the longest existing prefix.
///
/// A path that does not exist yet compares as if its missing tail stayed where
/// it was named, which is enough for a containment check before creation.
pub(super) fn resolved_path(path: &Path) -> PathBuf {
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

#[cfg(test)]
mod pairings_tests {
    use std::path::{Path, PathBuf};

    use super::{
        Config, PairingUpdate, Pairings, apply_pairing_update_at, normalized_workspace_path,
        persist_max_background_processes_at, persist_workspace_at, prepare_workspace,
        protected_roots_for, recorded_workspace_path, refuse_protected_workspace_against,
        refuse_workspace_among, resolve_pairing_workspace_with_home, save_pairing_into,
        space_key_for, space_workspace_among, space_workspace_from, workspace_slug,
    };

    /// One saved pairing for a Space, with values a fixture can compare.
    fn config(space_url: &str, workspace: &str) -> Config {
        Config {
            space_key: space_key_for(space_url).unwrap(),
            space_url: space_url.to_owned(),
            computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
            token: "machine-token".to_owned(),
            workspace: PathBuf::from(workspace),
            max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            trust_space_builds: false,
            direct: None,
            bridge: None,
            max_background_processes_pinned: false,
        }
    }

    #[test]
    fn a_versionless_pairing_table_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        std::fs::write(
            &path,
            r#"{
                "space_url": "http://127.0.0.1:7337",
                "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                "token": "old-token",
                "workspace": "/home/ada/.neha/workspaces"
            }"#,
        )
        .unwrap();

        let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
        assert!(error.contains("missing field `version`"), "{error}");
    }

    #[test]
    fn a_local_space_key_drops_only_its_changing_port() {
        // The stable Local Space hostname keeps its identity across a restart's
        // new port, so re-pairing updates one record instead of adding another.
        assert_eq!(
            space_key_for("http://neha-0123456789abcdef.localhost:7337").unwrap(),
            "http://neha-0123456789abcdef.localhost"
        );
        assert_eq!(
            space_key_for("http://neha-0123456789abcdef.localhost:7338").unwrap(),
            "http://neha-0123456789abcdef.localhost"
        );
        // Every other Space keeps its scheme, host, and port.
        assert_eq!(
            space_key_for("https://neha.example.com").unwrap(),
            "https://neha.example.com"
        );
        assert_eq!(
            space_key_for("http://127.0.0.1:7337").unwrap(),
            "http://127.0.0.1:7337"
        );
        assert_eq!(
            space_key_for("https://localhost:7337").unwrap(),
            "https://localhost:7337"
        );
        // A plain localhost keeps the port: another port is another Space.
        assert_ne!(
            space_key_for("http://127.0.0.1:7337").unwrap(),
            space_key_for("http://127.0.0.1:7338").unwrap()
        );
        // The https browser hostname is not the stable local identity.
        assert_eq!(
            space_key_for("https://neha-0123456789abcdef.localhost:8443").unwrap(),
            "https://neha-0123456789abcdef.localhost:8443"
        );
        // A trailing slash is normalized away before the key is chosen.
        assert_eq!(
            space_key_for("https://neha.example.com/").unwrap(),
            "https://neha.example.com"
        );
        // Only the exact generator shape is the stable browser host. A hand-
        // made name, a short hash, a long one, and non-hex text are ordinary
        // hosts whose ports are separate Spaces.
        for host in [
            "http://neha-dev.localhost:7000",
            "http://neha-0123456789abcde.localhost:7000",
            "http://neha-0123456789abcdef0.localhost:7000",
            "http://neha-0123456789abcdeg.localhost:7000",
        ] {
            assert_eq!(space_key_for(host).unwrap(), host.trim_end_matches('/'));
        }
        assert_ne!(
            space_key_for("http://neha-dev.localhost:7000").unwrap(),
            space_key_for("http://neha-dev.localhost:7001").unwrap()
        );
        // URL hosts are compared lowercase, so an uppercase spelling of the
        // generator's hash is the same Local Space.
        assert_eq!(
            space_key_for("http://neha-0123456789ABCDEF.localhost:7000").unwrap(),
            "http://neha-0123456789abcdef.localhost"
        );
    }

    #[test]
    fn a_version_three_pairing_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        std::fs::write(&path, r#"{"version":3,"spaces":[]}"#).unwrap();

        let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
        assert!(error.contains("version 3"), "{error}");
    }

    #[test]
    fn a_saved_record_with_zero_background_limit_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        let mut record = record_with(serde_json::json!({
            "max_background_processes": 0,
        }));
        let document = serde_json::json!({ "version": 2, "spaces": [record.clone()] });
        std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
        assert!(
            error.contains("background process limit") && error.contains("at least 1"),
            "{error}"
        );
        assert!(!error.contains("SECRET-TOKEN-MUST-NOT-APPEAR"), "{error}");

        record["max_background_processes"] = serde_json::json!(1);
        let document = serde_json::json!({ "version": 2, "spaces": [record] });
        std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        let loaded = Pairings::load_from(&path).unwrap();
        assert_eq!(loaded.spaces()[0].max_background_processes, 1);
    }

    /// One usable record, with some of its fields replaced.
    fn record_with(changes: serde_json::Value) -> serde_json::Value {
        let mut record = serde_json::json!({
            "space_key": "https://acme.example.com",
            "space_url": "https://acme.example.com",
            "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
            "token": "SECRET-TOKEN-MUST-NOT-APPEAR",
            "workspace": "/workspaces/acme",
        });
        for (field, value) in changes.as_object().unwrap() {
            record[field] = value.clone();
        }
        record
    }

    /// Every record the CLI refuses. The desktop's pairing-cli.test.js runs
    /// the same group through the real CLI, so both readers agree.
    fn unusable_records() -> Vec<(&'static str, serde_json::Value)> {
        vec![
            (
                "empty token",
                record_with(serde_json::json!({ "token": "" })),
            ),
            (
                "padded token",
                record_with(serde_json::json!({ "token": " SECRET " })),
            ),
            (
                "relative workspace",
                record_with(serde_json::json!({ "workspace": "workspaces/acme" })),
            ),
            (
                "parent workspace",
                record_with(serde_json::json!({ "workspace": "/workspaces/../acme" })),
            ),
            (
                "bad computer",
                record_with(serde_json::json!({ "computer": "not-an-id" })),
            ),
            (
                "version 4 computer",
                record_with(
                    serde_json::json!({ "computer": "01890a5d-ac96-474b-bcce-b302099a8057" }),
                ),
            ),
            (
                "padded key",
                record_with(serde_json::json!({ "space_key": " https://acme.example.com " })),
            ),
            (
                "numeric key",
                record_with(serde_json::json!({ "space_key": 7 })),
            ),
            (
                "padded url",
                record_with(serde_json::json!({ "space_url": " https://acme.example.com " })),
            ),
            (
                "double slash url",
                record_with(serde_json::json!({ "space_url": "https://acme.example.com//" })),
            ),
        ]
    }

    #[test]
    fn an_unusable_record_refuses_the_whole_table_without_echoing_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        let sibling =
            serde_json::to_value(config("https://studio.example.com", "/workspaces/studio"))
                .unwrap();

        for (name, record) in unusable_records() {
            for document in [
                serde_json::json!({ "version": 2, "spaces": [sibling, record.clone()] }),
                serde_json::json!({ "version": 2, "spaces": [record.clone(), sibling] }),
            ] {
                std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
                let bytes = std::fs::read(&path).unwrap();

                let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
                assert!(
                    !error.contains("SECRET-TOKEN-MUST-NOT-APPEAR"),
                    "{name}: {error}"
                );
                assert!(!error.contains("acme.example.com"), "{name}: {error}");

                // A write that finds the record refuses too, and leaves the
                // file exactly as it was.
                let third = desktop_record(
                    "https://third.example.com",
                    Path::new("/workspaces/third"),
                    "token-third",
                );
                assert!(
                    apply_pairing_update_at(&path, Path::new("/config"), third).is_err(),
                    "{name}"
                );
                assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
            }
        }
    }

    /// The sorted keys of a saved table.
    fn keys(saved: &Pairings) -> Vec<&str> {
        let mut keys: Vec<&str> = saved
            .spaces()
            .iter()
            .map(|space| space.space_key.as_str())
            .collect();
        keys.sort_unstable();
        keys
    }

    #[test]
    fn a_rollback_takes_back_only_the_record_its_transaction_wrote() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let path = config.join("computer.json");
        let written = "01890a5d-ac96-774b-bcce-b302099a8057";
        let remove_if = |space_key: &str, computer: Option<&str>| {
            apply_pairing_update_at(
                &path,
                &config,
                PairingUpdate::RemoveIf {
                    space_key: space_key.to_owned(),
                    computer: computer.map(str::to_owned),
                },
            )
            .unwrap()
        };

        // Before anything was written, a rollback changes nothing and creates
        // no file.
        assert!(!remove_if("https://a.example.com", Some(written)));
        assert!(!path.exists());

        // The sibling B was paired before A's transaction began.
        apply_pairing_update_at(
            &path,
            &config,
            desktop_record(
                "https://b.example.com",
                Path::new("/workspaces/b"),
                "token-b",
            ),
        )
        .unwrap();
        apply_pairing_update_at(
            &path,
            &config,
            desktop_record(
                "https://a.example.com",
                Path::new("/workspaces/a"),
                "token-a",
            ),
        )
        .unwrap();

        // A's transaction failed: its rollback names the key and the Computer
        // it wrote, and B is untouched.
        assert!(remove_if("https://a.example.com", Some(written)));
        assert_eq!(
            keys(&Pairings::load_from(&path).unwrap()),
            ["https://b.example.com"]
        );

        // A's next attempt waited, and a CLI pair wrote the same key with
        // another Computer before A failed. A's rollback leaves that record.
        apply_pairing_update_at(
            &path,
            &config,
            PairingUpdate::Upsert {
                space_key: "https://a.example.com".to_owned(),
                space_url: "https://a.example.com".to_owned(),
                computer: "01890a5d-ac96-774b-bcce-b302099a8058".to_owned(),
                token: "token-cli".to_owned(),
                workspace: PathBuf::from("/workspaces/a-cli"),
            },
        )
        .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(
            !remove_if("https://a.example.com", Some(written)),
            "the CLI's record is not the transaction's"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "an unchanged table is not rewritten"
        );
        assert_eq!(
            keys(&Pairings::load_from(&path).unwrap()),
            ["https://a.example.com", "https://b.example.com"]
        );

        // Without a Computer the key alone decides, and a missing key changes
        // nothing.
        assert!(remove_if("https://a.example.com", None));
        assert!(!remove_if("https://missing.example.com", None));
        assert_eq!(
            keys(&Pairings::load_from(&path).unwrap()),
            ["https://b.example.com"]
        );
    }

    #[test]
    fn origin_rules_match_the_desktop_identity_check() {
        // The desktop tests mirror these cases in pairing-cli.test.js, through
        // the real CLI: it is the only reader of the table.
        for refused in [
            "https://a.example.com?",
            "https://a.example.com#",
            "ftp://a.example.com",
            "http://a.example.com",
        ] {
            assert!(space_key_for(refused).is_err(), "{refused} must be refused");
        }
        assert_eq!(
            space_key_for("https://A.EXAMPLE.COM").unwrap(),
            "https://a.example.com"
        );
        assert_eq!(
            space_key_for("https://a.example.com/").unwrap(),
            "https://a.example.com"
        );
        assert_ne!(
            space_key_for("http://neha-0123456789abcdef.localhost:7000").unwrap(),
            space_key_for("http://neha-dev.localhost:7000").unwrap()
        );
        assert_eq!(
            space_key_for("http://neha-0123456789abcdef.localhost:7000").unwrap(),
            space_key_for("http://neha-0123456789abcdef.localhost:7001").unwrap()
        );
    }

    #[test]
    fn a_version_two_pairing_refuses_a_key_that_is_not_its_url() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        std::fs::write(
            &path,
            r#"{
                "version": 2,
                "spaces": [{
                    "space_key": "https://wrong.example.com",
                    "space_url": "https://neha.example.com",
                    "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                    "token": "machine-token",
                    "workspace": "/workspaces/neha"
                }]
            }"#,
        )
        .unwrap();

        let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
        assert!(
            error.contains("Space key that does not match its URL"),
            "{error}"
        );
        assert!(
            !error.contains("wrong.example.com") && !error.contains("neha.example.com"),
            "the error must not reflect the stored URL or key: {error}"
        );

        // A Local Space's key deliberately omits the port, so a URL whose
        // port changed still matches its record.
        std::fs::write(
            &path,
            r#"{
                "version": 2,
                "spaces": [{
                    "space_key": "http://neha-0123456789abcdef.localhost",
                    "space_url": "http://neha-0123456789abcdef.localhost:7444",
                    "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                    "token": "machine-token",
                    "workspace": "/workspaces/local"
                }]
            }"#,
        )
        .unwrap();
        let saved = Pairings::load_from(&path).unwrap();
        assert_eq!(saved.spaces().len(), 1);
        assert_eq!(
            saved.spaces()[0].space_url,
            "http://neha-0123456789abcdef.localhost:7444"
        );
    }

    #[test]
    fn interleaved_pair_writers_keep_every_record() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        Pairings::update_at(&path, |saved| {
            saved.upsert(config("https://first.example.com", "/workspaces/first"));
            Ok(())
        })
        .unwrap();

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut writers = Vec::new();
        for (space_url, workspace) in [
            ("https://second.example.com", "/workspaces/second"),
            ("https://third.example.com", "/workspaces/third"),
        ] {
            let path = path.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            let config = config(space_url, workspace);
            writers.push(std::thread::spawn(move || {
                // Both writers saw the same old table before either stored its
                // record, as pairing does while it waits for approval.
                let stale = Pairings::load_optional_from(&path).unwrap().unwrap();
                assert_eq!(stale.spaces().len(), 1);
                barrier.wait();
                Pairings::update_at(&path, |saved| {
                    saved.upsert(config);
                    Ok(())
                })
                .unwrap();
            }));
        }
        for writer in writers {
            writer.join().unwrap();
        }

        let saved = Pairings::load_from(&path).unwrap();
        let mut keys: Vec<&str> = saved
            .spaces()
            .iter()
            .map(|space| space.space_key.as_str())
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "https://first.example.com",
                "https://second.example.com",
                "https://third.example.com",
            ]
        );
    }

    #[test]
    fn a_pairing_workspace_is_checked_against_the_table_as_it_is_now() {
        let first = config("https://first.example.com", "/workspaces/first");
        let second = config("https://second.example.com", "/workspaces/second");
        let mut saved = Pairings::single(first);
        saved.upsert(second);

        // A pairing that finished while another Space already took this
        // directory must not add a second record on it.
        let new = config("https://third.example.com", "/workspaces/second");
        let error = save_pairing_into(&mut saved, &new, Path::new("/config"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("more than one Space"), "{error}");
        assert_eq!(saved.spaces().len(), 2, "the refused record was not added");
    }

    #[test]
    fn replacing_a_pairing_keeps_its_local_space_build_trust() {
        let mut trusted = config("https://neha.example.com", "/workspaces/neha");
        trusted.trust_space_builds = true;
        let mut saved = Pairings::single(trusted);
        let replacement = config("https://neha.example.com", "/workspaces/neha");
        save_pairing_into(&mut saved, &replacement, Path::new("/config")).unwrap();
        assert!(saved.spaces()[0].trust_space_builds);
    }

    #[test]
    fn a_failed_pairing_write_leaves_no_temporary_behind() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        // Renaming a file over a directory fails after the temporary exists.
        std::fs::create_dir(&path).unwrap();
        let pairings = Pairings::single(config("https://neha.example.com", "/workspaces/neha"));

        pairings.save_to(&path).unwrap_err();

        let leftovers: Vec<String> = std::fs::read_dir(directory.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".computer.json."))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_second_space_refuses_a_shared_or_nested_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let configuration = directory.path().join(".config/neha");
        let first = directory.path().join(".neha/workspaces");

        for workspace in [
            configuration.join("workspace"),
            first.clone(),
            first.join("second"),
            directory.path().join(".neha"),
        ] {
            assert!(
                refuse_workspace_among(&configuration, std::slice::from_ref(&first), &workspace)
                    .is_err(),
                "{} must be refused",
                workspace.display()
            );
        }

        // A sibling whose name starts with the first root's name is not inside
        // it, and a per-Space root beside the old one is free.
        for workspace in [
            directory.path().join(".neha/workspaces-other"),
            directory.path().join(".neha/computer-workspaces/example"),
        ] {
            refuse_workspace_among(&configuration, std::slice::from_ref(&first), &workspace)
                .unwrap();
        }
    }

    #[test]
    fn a_windows_workspace_comparison_ignores_case_and_verbatim_prefixes() {
        use neha::folder::PathStyle;

        let config = Path::new(r"\\?\C:\Users\Ada\.config\neha");
        for workspace in [
            Path::new(r"c:\users\ada\.config\neha\workspace"),
            Path::new(r"C:\Users\ADA\.config\neha"),
        ] {
            let error = super::refuse_workspace_paths(config, workspace, PathStyle::Windows)
                .expect_err("a case-variant workspace inside the configuration is refused");
            assert!(
                error.to_string().contains("configuration directory"),
                "{error}"
            );
        }
        assert!(
            super::refuse_workspace_paths(
                config,
                Path::new(r"c:\users\ada\.config\neha-other"),
                PathStyle::Windows,
            )
            .is_ok(),
            "a sibling whose name starts with the configuration is outside it"
        );
        assert!(
            super::refuse_workspace_paths(config, Path::new(r"c:\users\ada"), PathStyle::Windows,)
                .is_err(),
            "a workspace containing the configuration directory is refused"
        );
    }

    #[test]
    fn pairing_the_same_space_replaces_only_its_record() {
        let first = config("https://a.example.com", "/workspaces/a");
        let second = config("https://b.example.com", "/workspaces/b");
        let mut pairings = Pairings::single(first.clone());
        pairings.upsert(second.clone());

        let mut replacement = first;
        replacement.computer = "01890a5d-ac96-774b-bcce-b302099a8058".to_owned();
        replacement.token = "new-token".to_owned();
        pairings.upsert(replacement.clone());

        assert_eq!(pairings.spaces(), &[replacement, second]);
    }

    #[test]
    fn new_local_spaces_share_local_and_degrade_when_it_is_taken() {
        let home = PathBuf::from("/home/ada");
        let local_key = "http://neha-0123456789abcdef.localhost";
        let local = space_workspace_from(Some(home.clone()), local_key).unwrap();
        assert_eq!(local, home.join(".neha/local"));
        // The same Local Space always resolves to one root, and every other
        // Local Space defaults to the same root until it is occupied.
        assert_eq!(
            space_workspace_from(Some(home.clone()), "http://127.0.0.1:7337").unwrap(),
            local
        );
        let degraded =
            space_workspace_among(Some(home.clone()), local_key, std::slice::from_ref(&local))
                .unwrap();
        assert_eq!(
            degraded,
            home.join(".neha/local-6c8b85a532fcf796"),
            "a second Local Space degrades to local-<digest of its key>"
        );
        // A workspace that contains ~/.neha/local occupies it too.
        let containing = home.join(".neha");
        assert_eq!(
            space_workspace_among(
                Some(home.clone()),
                local_key,
                std::slice::from_ref(&containing),
            )
            .unwrap(),
            degraded
        );
        let error = space_workspace_from(None, local_key)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--working-dir"), "{error}");
    }

    #[test]
    fn a_remote_space_slug_strips_the_scheme_and_never_equals_local() {
        let home = PathBuf::from("/home/ada");
        let workspace =
            space_workspace_from(Some(home.clone()), "https://neha.example.com").unwrap();
        assert_eq!(
            workspace,
            home.join(".neha/neha-example-com-3617011258ab1008")
        );
        assert_eq!(
            workspace_slug("https://neha.example.com"),
            "neha-example-com-3617011258ab1008"
        );
        assert_eq!(
            workspace_slug("http://nev.example.com"),
            "nev-example-com-1cfbd9ee85003671"
        );
        assert_eq!(
            workspace_slug("https://local"),
            "local-305664bd74ef651e",
            "the digest suffix keeps a Space named local from taking ~/.neha/local"
        );
        assert_ne!(workspace_slug("https://local"), "local");
        assert_eq!(workspace_slug("https://"), "space-66dfeeedabf1f022");
        let long_key = format!("https://{}", "a".repeat(45));
        assert_eq!(
            workspace_slug(&long_key),
            format!("{}-1be81a33076f22ed", "a".repeat(40)),
            "the readable part is truncated to 40 characters before the digest"
        );
        assert_ne!(
            workspace_slug("https://a.example.com"),
            workspace_slug("https://b.example.com")
        );
        // A loopback URL is a Local Space even when it carries a port.
        assert_eq!(
            space_workspace_from(Some(home), "http://localhost:7337").unwrap(),
            PathBuf::from("/home/ada/.neha/local")
        );
    }

    #[test]
    fn a_saved_pairing_keeps_its_workspace_instead_of_the_new_default() {
        let directory = tempfile::tempdir().unwrap();
        let configuration = directory.path().join(".config/neha");
        let old = directory.path().join("old-computer-workspaces/first");
        let saved = config("http://127.0.0.1:7337", old.to_str().unwrap());
        let pairings = Pairings::single(saved);
        let home = directory.path().join("home");
        let (workspace, secure) = resolve_pairing_workspace_with_home(
            &pairings,
            &configuration,
            "http://127.0.0.1:7337",
            None,
            Some(home.clone()),
        )
        .unwrap();
        assert_eq!(workspace, old);
        assert!(!secure, "an existing pairing never re-secures its root");

        // An explicit --working-dir still wins over the saved root.
        let chosen = directory.path().join("chosen");
        let (workspace, secure) = resolve_pairing_workspace_with_home(
            &pairings,
            &configuration,
            "http://127.0.0.1:7337",
            Some(chosen.clone()),
            Some(home),
        )
        .unwrap();
        assert_eq!(workspace, chosen);
        assert!(!secure);
    }

    #[test]
    fn a_second_local_space_degrades_its_default_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let configuration = directory.path().join(".config/neha");
        let home = directory.path().join("home");
        let local = home.join(".neha/local");
        let first = config(
            "http://neha-0123456789abcdef.localhost",
            local.to_str().unwrap(),
        );
        let pairings = Pairings::single(first);
        let second_key = "http://127.0.0.1:7337";
        let (workspace, secure) = resolve_pairing_workspace_with_home(
            &pairings,
            &configuration,
            second_key,
            None,
            Some(home.clone()),
        )
        .unwrap();
        assert_eq!(
            workspace,
            home.join(".neha/local-73f4355deb1ac377"),
            "another Local Space already holds ~/.neha/local"
        );
        assert!(
            secure,
            "a degraded new default is still a fresh private root"
        );
    }

    #[test]
    fn persist_workspace_updates_one_record_and_refuses_nesting() {
        let directory = tempfile::tempdir().unwrap();
        let config_directory = directory.path().join("config");
        let table = directory.path().join("computer.json");
        let spaces = directory.path().join("spaces");
        let acme = spaces.join("acme");
        let studio = spaces.join("studio");
        let mut pairings =
            Pairings::single(config("https://acme.example.com", acme.to_str().unwrap()));
        pairings.upsert(config(
            "https://studio.example.com",
            studio.to_str().unwrap(),
        ));
        pairings.save_to(&table).unwrap();

        let moved = spaces.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let canonical = std::fs::canonicalize(&moved).unwrap();
        let saved = persist_workspace_at(
            &table,
            &config_directory,
            "https://acme.example.com",
            &moved,
        )
        .unwrap();
        assert_eq!(saved, canonical);
        let reloaded = Pairings::load_from(&table).unwrap();
        let acme_saved = reloaded
            .spaces()
            .iter()
            .find(|space| space.space_key == "https://acme.example.com")
            .unwrap();
        assert_eq!(acme_saved.workspace, canonical);
        let studio_saved = reloaded
            .spaces()
            .iter()
            .find(|space| space.space_key == "https://studio.example.com")
            .unwrap();
        assert_eq!(studio_saved.workspace, studio, "the other Space stays put");

        // A candidate inside another Space's Workspace, or one that contains
        // it, is refused and the table stays unchanged.
        for candidate in [studio.join("nested"), spaces.clone()] {
            std::fs::create_dir_all(&candidate).unwrap();
            let error = persist_workspace_at(
                &table,
                &config_directory,
                "https://acme.example.com",
                &candidate,
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("another Space's working directory"),
                "{}: {error}",
                candidate.display()
            );
        }
        let reloaded = Pairings::load_from(&table).unwrap();
        let acme_saved = reloaded
            .spaces()
            .iter()
            .find(|space| space.space_key == "https://acme.example.com")
            .unwrap();
        assert_eq!(acme_saved.workspace, canonical);

        let error = persist_workspace_at(
            &table,
            &config_directory,
            "https://unknown.example.com",
            &moved,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("no Local Computer pairing matches"),
            "{error}"
        );

        // A candidate inside the Computer's configuration directory is
        // refused by the same guard.
        let inside_config = config_directory.join("nested");
        std::fs::create_dir_all(&inside_config).unwrap();
        let error = persist_workspace_at(
            &table,
            &config_directory,
            "https://acme.example.com",
            &inside_config,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("Computer's configuration directory"),
            "{error}"
        );
        assert_eq!(
            Pairings::load_from(&table)
                .unwrap()
                .spaces()
                .iter()
                .find(|space| space.space_key == "https://acme.example.com")
                .unwrap()
                .workspace,
            canonical
        );
    }

    #[test]
    fn persist_max_background_processes_updates_one_record_and_omits_the_default() {
        let directory = tempfile::tempdir().unwrap();
        let table = directory.path().join("computer.json");
        let spaces = directory.path().join("spaces");
        let acme = spaces.join("acme");
        let studio = spaces.join("studio");
        let mut pairings =
            Pairings::single(config("https://acme.example.com", acme.to_str().unwrap()));
        pairings.upsert(config(
            "https://studio.example.com",
            studio.to_str().unwrap(),
        ));
        pairings.save_to(&table).unwrap();

        persist_max_background_processes_at(&table, "https://acme.example.com", 25).unwrap();
        let reloaded = Pairings::load_from(&table).unwrap();
        assert_eq!(
            reloaded
                .spaces()
                .iter()
                .find(|space| space.space_key == "https://acme.example.com")
                .unwrap()
                .max_background_processes,
            25
        );
        assert_eq!(
            reloaded
                .spaces()
                .iter()
                .find(|space| space.space_key == "https://studio.example.com")
                .unwrap()
                .max_background_processes,
            neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            "the other Space stays put"
        );
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&table).unwrap()).unwrap();
        assert_eq!(
            raw["spaces"][0]["max_background_processes"],
            serde_json::json!(25)
        );

        persist_max_background_processes_at(
            &table,
            "https://acme.example.com",
            neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        )
        .unwrap();
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&table).unwrap()).unwrap();
        assert!(
            raw["spaces"][0].get("max_background_processes").is_none(),
            "the default serializes as an omitted field: {raw}"
        );

        let error = persist_max_background_processes_at(&table, "https://unknown.example.com", 25)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("no Local Computer pairing matches"),
            "{error}"
        );
    }

    #[test]
    fn protected_directories_refuse_but_default_workspaces_pass() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let config = root.join("config");
        let standard = root.join("xdg/neha");
        let credential = root.join("credentials/credential.json");
        let space_home = root.join("space-data/home");
        let home = root.join("users/ada");
        let protected = protected_roots_for(
            &config,
            Some(standard.clone()),
            Some(&credential),
            Some(space_home.clone()),
            &[],
            &[],
        );

        // Default Workspaces under ~/.neha and an explicit ordinary folder are
        // outside every protected root.
        for workspace in [
            home.join(".neha/local"),
            home.join(".neha/neha-example-com-3617011258ab1008"),
            root.join("work"),
        ] {
            refuse_protected_workspace_against(&protected, &workspace, &[]).unwrap();
        }

        // A protected directory, anything inside it, and anything containing
        // it are refused with the protected directory's own words.
        let containing_space = root.join("space-data");
        for (workspace, words) in [
            (config.clone(), "Computer's configuration directory"),
            (config.join("nested"), "Computer's configuration directory"),
            (standard.clone(), "Neha configuration directory"),
            (standard.join("nested"), "Neha configuration directory"),
            (
                credential.parent().unwrap().to_path_buf(),
                "Neha credential directory",
            ),
            (
                credential.parent().unwrap().join("nested"),
                "Neha credential directory",
            ),
            (space_home.clone(), "Space's data directory"),
            (space_home.join("nested"), "Space's data directory"),
            (containing_space, "Space's data directory"),
        ] {
            let error = refuse_protected_workspace_against(&protected, &workspace, &[])
                .expect_err("a protected workspace is refused");
            assert!(
                error.to_string().contains(words),
                "{}: {error}",
                workspace.display()
            );
        }

        // A sibling Workspace that merely starts with the same name stays
        // usable.
        refuse_protected_workspace_against(&protected, &root.join("space-data-other"), &[])
            .unwrap();

        // Another Space's Workspace still refuses nesting beside protection.
        let other = root.join("spaces/one");
        for (workspace, words) in [
            (
                other.join("nested"),
                "inside another Space's working directory",
            ),
            (
                root.join("spaces"),
                "contains another Space's working directory",
            ),
        ] {
            let error = refuse_protected_workspace_against(
                &protected,
                &workspace,
                std::slice::from_ref(&other),
            )
            .expect_err("a nested Space workspace is refused");
            assert!(
                error.to_string().contains(words),
                "{}: {error}",
                workspace.display()
            );
        }
    }

    #[test]
    fn a_workspace_spelling_is_checked_before_it_is_created() {
        let home = PathBuf::from("/home/ada");
        for accepted in [
            home.join(".neha/local"),
            home.join(".neha/neha-example-com-3617011258ab1008"),
            PathBuf::from("/tmp/work"),
        ] {
            assert_eq!(normalized_workspace_path(&accepted).unwrap(), accepted);
        }
        // A recorded POSIX spelling ending in a space is valid and is not
        // trimmed by the recorded check.
        let spaced = PathBuf::from("/tmp/Neha ");
        assert_eq!(recorded_workspace_path(&spaced).unwrap(), spaced);
        for bad in [
            PathBuf::from("/"),
            PathBuf::from("/tmp/../etc"),
            PathBuf::from(r"\\server\share"),
        ] {
            assert!(recorded_workspace_path(&bad).is_err(), "{bad:?}");
        }

        // An explicit `--working-dir` spelling is still trimmed.
        let directory = tempfile::tempdir().unwrap();
        let configuration = directory.path().join(".config/neha");
        let chosen = directory.path().join("work ");
        let (workspace, _) = resolve_pairing_workspace_with_home(
            &Pairings::default(),
            &configuration,
            "https://a.example.com",
            Some(chosen),
            Some(directory.path().join("home")),
        )
        .unwrap();
        assert_eq!(workspace, directory.path().join("work"));

        for (bad, shown, words) in [
            (r"\\server\share", r"\\server\share", "UNC or device path"),
            (
                r"\\?\UNC\server\share",
                r"\\server\share",
                "UNC or device path",
            ),
            ("/", "/", "cannot be a root directory"),
            (r"C:\", r"C:\", "cannot be a drive root"),
            ("/tmp/../etc", "/tmp/../etc", "cannot contain `..`"),
            ("relative/path", "relative/path", "must be an absolute path"),
        ] {
            let error = normalized_workspace_path(Path::new(bad))
                .expect_err("an unusable Workspace spelling is refused")
                .to_string();
            assert!(
                error.contains(shown) && error.contains(words),
                "{bad:?}: {error}"
            );
        }

        // `prepare_workspace` refuses an unusable spelling before creating it.
        let error = prepare_workspace(Path::new(r"\\server\share"), false)
            .expect_err("a UNC Workspace is refused before creation")
            .to_string();
        assert!(error.contains("UNC or device path"), "{error}");

        // A normal explicit directory is still created and resolved.
        let work = directory.path().join("work");
        let prepared = prepare_workspace(&work, true).unwrap();
        assert_eq!(
            std::fs::canonicalize(&prepared).unwrap(),
            std::fs::canonicalize(&work).unwrap()
        );
        assert!(work.is_dir());
    }

    #[test]
    fn a_saved_workspace_spelling_is_validated_on_load_and_upsert() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        let document = |workspace: &str| {
            serde_json::json!({
                "version": 2,
                "spaces": [{
                    "space_key": "https://a.example.com",
                    "space_url": "https://a.example.com",
                    "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                    "token": "machine-token",
                    "workspace": workspace,
                }]
            })
        };
        for bad in ["/", r"\\server\share", "relative/path", "/tmp/../etc"] {
            std::fs::write(&path, document(bad).to_string()).unwrap();
            let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
            assert!(
                error.contains("unusable working directory") && error.contains(bad),
                "{bad}: {error}"
            );
        }
        // A normal default root still loads with its spelling unchanged.
        let default = directory.path().join("home/.neha/local");
        std::fs::write(&path, document(default.to_str().unwrap()).to_string()).unwrap();
        assert_eq!(
            Pairings::load_from(&path).unwrap().spaces()[0].workspace,
            default
        );
        // A saved POSIX path ending in a space keeps that spelling.
        #[cfg(not(windows))]
        {
            let spaced = directory.path().join("Neha ");
            std::fs::write(&path, document(spaced.to_str().unwrap()).to_string()).unwrap();
            assert_eq!(
                Pairings::load_from(&path).unwrap().spaces()[0].workspace,
                spaced
            );
            let (resolved, _) = resolve_pairing_workspace_with_home(
                &Pairings::single(config("https://a.example.com", spaced.to_str().unwrap())),
                &directory.path().join("config"),
                "https://a.example.com",
                None,
                Some(directory.path().join("home")),
            )
            .unwrap();
            assert_eq!(
                resolved, spaced,
                "an old pairing keeps its recorded spelling"
            );
        }

        // A desktop upsert refuses an unsafe Workspace and writes no table.
        let config_directory = directory.path().join("config");
        std::fs::create_dir_all(&config_directory).unwrap();
        let table = config_directory.join("computer.json");
        for bad in [Path::new("/"), Path::new(r"\\server\share")] {
            let error = apply_pairing_update_at(
                &table,
                &config_directory,
                desktop_record("https://a.example.com", bad, "token-a"),
            )
            .unwrap_err()
            .to_string();
            let shown = bad.display().to_string();
            assert!(
                error.contains("the pairing working directory is not usable")
                    && error.contains(&shown),
                "{bad:?}: {error}"
            );
        }
        assert!(!table.exists(), "a refused upsert writes no table");

        // A valid legacy spelling is written back unchanged.
        #[cfg(not(windows))]
        {
            let spaced_directory = directory.path().join("spaced-config");
            std::fs::create_dir_all(&spaced_directory).unwrap();
            let spaced_table = spaced_directory.join("computer.json");
            let spaced = directory.path().join("Neha ");
            apply_pairing_update_at(
                &spaced_table,
                &spaced_directory,
                desktop_record("https://a.example.com", &spaced, "token-a"),
            )
            .unwrap();
            assert_eq!(
                Pairings::load_from(&spaced_table).unwrap().spaces()[0].workspace,
                spaced
            );
        }
    }

    fn desktop_record(url: &str, workspace: &Path, token: &str) -> PairingUpdate {
        PairingUpdate::Upsert {
            space_key: space_key_for(url).unwrap(),
            space_url: url.to_owned(),
            computer: "01890a5d-ac96-774b-bcce-b302099a8057".to_owned(),
            token: token.to_owned(),
            workspace: workspace.to_path_buf(),
        }
    }

    #[test]
    fn concurrent_desktop_updates_keep_both_records() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let path = config.join("computer.json");
        let acme_workspace = directory.path().join("workspace-acme");
        let studio_workspace = directory.path().join("workspace-studio");
        let first_path = path.clone();
        let second_path = path.clone();
        let first_root = config.clone();
        let second_root = config.clone();
        let first = std::thread::spawn(move || {
            apply_pairing_update_at(
                &first_path,
                &first_root,
                desktop_record("https://acme.example.com", &acme_workspace, "token-acme"),
            )
            .unwrap()
        });
        let second = std::thread::spawn(move || {
            apply_pairing_update_at(
                &second_path,
                &second_root,
                desktop_record(
                    "https://studio.example.com",
                    &studio_workspace,
                    "token-studio",
                ),
            )
            .unwrap()
        });
        assert!(first.join().unwrap());
        assert!(second.join().unwrap());

        let saved = Pairings::load_from(&path).unwrap();
        assert_eq!(saved.spaces().len(), 2);
        assert!(
            saved
                .spaces()
                .iter()
                .any(|space| space.space_key == "https://acme.example.com")
        );
        assert!(
            saved
                .spaces()
                .iter()
                .any(|space| space.space_key == "https://studio.example.com")
        );
    }

    #[test]
    fn a_desktop_upsert_refuses_a_parent_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let path = config.join("computer.json");
        let error = apply_pairing_update_at(
            &path,
            &config,
            desktop_record(
                "https://acme.example.com",
                &config.join("..").join("escape"),
                "token",
            ),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("cannot contain `..`"), "{error}");
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_desktop_upsert_refuses_a_workspace_symlinked_to_the_config_directory() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let path = config.join("computer.json");
        let link = directory.path().join("workspace-link");
        std::os::unix::fs::symlink(&config, &link).unwrap();
        let error = apply_pairing_update_at(
            &path,
            &config,
            desktop_record("https://acme.example.com", &link, "token"),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("configuration directory"), "{error}");
    }

    #[test]
    fn pairing_code_names_its_space_and_takes_no_ticket() {
        let error = super::validate_pair_mode(None, true, false, false, false)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("--pairing-code needs --space <url>"),
            "{error}"
        );

        let error = super::validate_pair_mode(Some("https://localhost"), true, false, false, true)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("--pairing-code pairs with a code; leave out --ticket-file"),
            "{error}"
        );

        let error =
            super::validate_pair_mode(Some("https://neha.example.com"), false, false, false, true)
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("--ticket-file pairs with a Space on this machine"),
            "{error}"
        );

        assert_eq!(
            super::validate_pair_mode(Some("http://127.0.0.1:7337"), true, false, false, false)
                .unwrap(),
            super::PairMode::Code("http://127.0.0.1:7337".to_owned())
        );
        assert_eq!(
            super::validate_pair_mode(Some("https://neha.example.com"), false, false, false, false)
                .unwrap(),
            super::PairMode::Code("https://neha.example.com".to_owned())
        );
        assert_eq!(
            super::validate_pair_mode(Some("http://127.0.0.1:7337"), false, false, false, true)
                .unwrap(),
            super::PairMode::Local(Some("http://127.0.0.1:7337".to_owned()))
        );
    }

    #[test]
    fn a_pairing_token_names_its_space_and_takes_no_other_input() {
        // The two token inputs cannot be given together.
        let error =
            super::validate_pair_mode(Some("https://neha.example.com"), false, true, true, false)
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("--connect") && error.contains("--connect-stdin"),
            "{error}"
        );

        // Without --space validation accepts either input: a direct connect
        // code names its own Space, while a one-time pairing token still
        // needs --space once the pasted text turns out to be a token.
        for (connect, connect_stdin, source, flag) in [
            (true, false, super::TokenInput::Interactive, "--connect"),
            (false, true, super::TokenInput::Stdin, "--connect-stdin"),
        ] {
            assert_eq!(
                super::validate_pair_mode(None, false, connect, connect_stdin, false).unwrap(),
                super::PairMode::Token {
                    space_url: None,
                    source,
                }
            );
            let error = super::token_space_url(None, source)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!("{flag} needs --space <url>")),
                "{error}"
            );
        }

        // Neither combines with the older pairing inputs.
        let error =
            super::validate_pair_mode(Some("https://neha.example.com"), true, true, false, false)
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("--connect pairs with a one-time pairing token")
                && error.contains("--pairing-code"),
            "{error}"
        );
        let error =
            super::validate_pair_mode(Some("https://neha.example.com"), false, false, true, true)
                .unwrap_err()
                .to_string();
        assert!(
            error.contains("--connect-stdin pairs with a one-time pairing token")
                && error.contains("--ticket-file"),
            "{error}"
        );

        // The mode keeps the normalized Space and how the token is read.
        assert_eq!(
            super::validate_pair_mode(Some("https://neha.example.com/"), false, true, false, false)
                .unwrap(),
            super::PairMode::Token {
                space_url: Some("https://neha.example.com".to_owned()),
                source: super::TokenInput::Interactive,
            }
        );
        assert_eq!(
            super::validate_pair_mode(Some("http://127.0.0.1:7337"), false, false, true, false)
                .unwrap(),
            super::PairMode::Token {
                space_url: Some("http://127.0.0.1:7337".to_owned()),
                source: super::TokenInput::Stdin,
            }
        );
    }
}

#[cfg(test)]
mod pending_pair_tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    use super::{PendingPair, pairing_token_from, pending_for, pending_path_in, remove_pending};
    use crate::client::is_pairing_token;

    /// One distinct secret in the shape the Space issues.
    fn secret(byte: u8) -> String {
        URL_SAFE_NO_PAD.encode([byte; 32])
    }

    #[test]
    fn a_pending_pairing_is_private_and_resumed_by_the_same_exchange() {
        let directory = tempfile::tempdir().unwrap();
        let path = pending_path_in(directory.path());
        assert!(PendingPair::load_from(&path).unwrap().is_none());
        assert!(pending_path_in(directory.path()).ends_with("pending_pair.json"));

        let first = pending_for(
            &path,
            "https://neha.example.com",
            &secret(1),
            "/workspaces/a",
            "pluto",
        )
        .unwrap();
        assert_eq!(first.version, 1);
        assert_eq!(first.space_url, "https://neha.example.com");
        assert_eq!(first.token, secret(1));
        assert_eq!(first.machine, "pluto");
        assert_eq!(first.workspace, "/workspaces/a");
        assert!(!first.request_id.is_empty());
        assert!(first.request_id.len() <= 128);
        assert!(is_pairing_token(&first.credential));

        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["version"], 1);
        assert_eq!(saved["space_url"], "https://neha.example.com");
        assert_eq!(saved["token"], secret(1));
        assert_eq!(saved["request_id"], first.request_id);
        assert_eq!(saved["credential"], first.credential);
        assert_eq!(saved["machine"], "pluto");
        assert_eq!(saved["workspace"], "/workspaces/a");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "the pending pairing is private to the machine user"
            );
        }

        // The same Space, token, and Workspace resume the same exchange, and
        // resuming does not rewrite the file.
        let bytes = std::fs::read(&path).unwrap();
        let resumed = pending_for(
            &path,
            "https://neha.example.com",
            &secret(1),
            "/workspaces/a",
            "pluto",
        )
        .unwrap();
        assert_eq!(resumed, first);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        // Another Space, token, or Workspace starts a new exchange.
        let mut current = first;
        for (space_url, token, workspace) in [
            ("https://neha.example.com", secret(2), "/workspaces/a"),
            ("https://other.example.com", secret(1), "/workspaces/a"),
            ("https://neha.example.com", secret(1), "/workspaces/b"),
        ] {
            let next = pending_for(&path, space_url, &token, workspace, "pluto").unwrap();
            assert_ne!(next.request_id, current.request_id);
            assert_ne!(next.credential, current.credential);
            assert_eq!(next.space_url, space_url);
            assert_eq!(next.token, token);
            assert_eq!(next.workspace, workspace);
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["request_id"], next.request_id);
            assert_eq!(saved["credential"], next.credential);
            current = next;
        }
    }

    #[test]
    fn a_pending_pairing_that_cannot_be_resumed_is_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = pending_path_in(directory.path());
        let good = PendingPair {
            version: 1,
            space_url: "https://neha.example.com".to_owned(),
            token: secret(1),
            request_id: "previous-request".to_owned(),
            credential: secret(3),
            machine: "pluto".to_owned(),
            workspace: "/workspaces/a".to_owned(),
        };
        let mutated = |field: &str, value: serde_json::Value| {
            let mut document = serde_json::to_value(&good).unwrap();
            document[field] = value;
            document.to_string()
        };
        let documents = [
            "not json at all".to_owned(),
            serde_json::json!({"version": 1}).to_string(),
            mutated("version", serde_json::json!(2)),
            mutated("credential", serde_json::json!("short")),
            mutated("token", serde_json::json!("short")),
            mutated("request_id", serde_json::json!("")),
            mutated("request_id", serde_json::json!(" previous-request ")),
            mutated("request_id", serde_json::json!("a".repeat(129))),
            mutated("space_url", serde_json::json!(" ")),
            mutated("workspace", serde_json::json!("")),
        ];
        for document in documents {
            std::fs::write(&path, &document).unwrap();
            assert!(
                PendingPair::load_from(&path).unwrap().is_none(),
                "{document}"
            );

            // Pairing replaces the unusable file instead of refusing to run.
            let pending = pending_for(
                &path,
                "https://neha.example.com",
                &secret(1),
                "/workspaces/a",
                "pluto",
            )
            .unwrap();
            assert_ne!(pending.request_id, "previous-request", "{document}");
            assert_ne!(pending.credential, secret(3), "{document}");
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["request_id"], pending.request_id);
            assert_eq!(saved["credential"], pending.credential);
        }
    }

    #[test]
    fn a_pending_pairing_is_removed_and_a_missing_one_is_already_clean() {
        let directory = tempfile::tempdir().unwrap();
        let path = pending_path_in(directory.path());

        remove_pending(&path);
        assert!(!path.exists());

        pending_for(
            &path,
            "https://neha.example.com",
            &secret(1),
            "/workspaces/a",
            "pluto",
        )
        .unwrap();
        assert!(path.exists());
        remove_pending(&path);
        assert!(!path.exists());

        // Removing it again is not an error either.
        remove_pending(&path);
    }

    #[test]
    fn a_pasted_pairing_token_is_trimmed_and_checked_without_echoing_it() {
        let token = secret(7);
        assert_eq!(
            pairing_token_from(&format!("  {token}  \r\n")).unwrap(),
            token
        );

        let error = pairing_token_from(" \r\n").unwrap_err().to_string();
        assert!(error.contains("empty"), "{error}");

        let pasted = "SECRET-PAIRING-TOKEN";
        let error = pairing_token_from(pasted).unwrap_err().to_string();
        assert!(error.contains("not usable"), "{error}");
        assert!(
            !error.contains(pasted),
            "the error echoed the pasted value: {error}"
        );
    }
}

#[cfg(test)]
mod direct_pairing_tests {
    use std::path::PathBuf;

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use neha_p2p::{ConnectCodeOptions, ConnectCodeV1, P2pIdentity};

    use super::{
        Config, Pairings, PendingDirectPair, direct_code_from_input, direct_computer_code,
        direct_target_from_saved, peer_origin_from_code, pending_direct_for,
        pending_direct_path_in, saved_direct_target, space_key_for,
    };
    use crate::direct::{DirectTarget, DirectTargetExt as _, extract_connect_code};

    const SPACE_NOW: u64 = 1_800_000_000;
    const COMPUTER: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

    fn code(identity: &P2pIdentity, computer_pair: bool) -> (ConnectCodeV1, String) {
        let code = ConnectCodeV1::issue(
            identity,
            ConnectCodeOptions {
                computer_pair,
                ..ConnectCodeOptions::default()
            },
            SPACE_NOW,
        )
        .unwrap();
        let text = code.encode().unwrap();
        (code, text)
    }

    fn target_for(code: &ConnectCodeV1) -> DirectTarget {
        DirectTarget {
            endpoint_id: URL_SAFE_NO_PAD.encode(code.space_endpoint_id.as_bytes()),
            hints: vec!["192.0.2.7:4433".to_owned()],
            relay_url: Some("https://relay.example.com".to_owned()),
            ca_sha256: Some("ab".repeat(32)),
            qad_port: Some(7842),
            relay_token: Some("relay-token".to_owned()),
            cookie_name: Some("neha_session".to_owned()),
            space_id: None,
            space_address: None,
            space_name: None,
        }
    }

    #[test]
    fn a_connect_code_and_mixed_link_name_the_computer_space() {
        let identity = P2pIdentity::generate();
        let (computer_code, computer_text) = code(&identity, true);
        let expected = format!(
            "https://{}.p2p.neha.invalid",
            neha_p2p::slug16_of(computer_code.space_endpoint_id)
        );
        assert_eq!(peer_origin_from_code(&computer_code), expected);
        assert_eq!(direct_computer_code(&computer_text).unwrap().1, expected);
        assert_eq!(target_for(&computer_code).peer_origin(), expected);

        // A bare code, a plain mixed link, and a percent-encoded link all
        // reduce to the one code the parser accepts.
        let encoded_fragment = computer_text.replace(':', "%3A").replace('/', "%2F");
        for raw in [
            computer_text.clone(),
            format!("  {computer_text}\r\n"),
            format!("https://space.example.com/connect#p2p={computer_text}"),
            format!("https://space.example.com/connect#p2p={encoded_fragment}"),
            format!("https://space.example.com/connect?pair=nonce#p2p={computer_text}&x=1"),
        ] {
            assert_eq!(
                extract_connect_code(&raw).as_deref(),
                Some(computer_text.as_str())
            );
            assert_eq!(
                direct_code_from_input(raw.trim()).unwrap().as_deref(),
                Some(computer_text.as_str()),
                "{raw}"
            );
        }

        // A one-time pairing token is left for the older token flow, while a
        // link that aimed at a connect code and carries none is refused.
        assert_eq!(direct_code_from_input("not a connect code").unwrap(), None);
        let error = direct_code_from_input("https://space.example.com/connect#p2p=bad")
            .unwrap_err()
            .to_string();
        assert!(error.contains("neha-connect/1"), "{error}");
        let error = direct_code_from_input("neha-connect/2:abc")
            .unwrap_err()
            .to_string();
        assert!(error.contains("neha-connect/1"), "{error}");

        // A device connect code never pairs a Computer.
        let (_, device_text) = code(&identity, false);
        let error = direct_computer_code(&device_text).unwrap_err().to_string();
        assert!(
            error.contains("neha login --connect")
                && error.contains("computer pair-token --direct"),
            "{error}"
        );
        let error = direct_computer_code(&format!("{computer_text}x"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("not valid or has expired"), "{error}");
        let error = direct_computer_code("neha-connect/1:not-base64!")
            .unwrap_err()
            .to_string();
        assert!(error.contains("not valid or has expired"), "{error}");
    }

    #[test]
    fn a_direct_pairing_config_round_trips_its_canonical_origin_and_target() {
        let identity = P2pIdentity::generate();
        let (computer_code, _) = code(&identity, true);
        let target = target_for(&computer_code);
        let origin = target.peer_origin();
        let config = Config {
            space_key: space_key_for(&origin).unwrap(),
            space_url: origin.clone(),
            computer: COMPUTER.to_owned(),
            token: "machine-token".to_owned(),
            workspace: PathBuf::from("/workspaces/direct"),
            max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            trust_space_builds: false,
            direct: Some(saved_direct_target(&target)),
            bridge: None,
            max_background_processes_pinned: false,
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        Pairings::single(config.clone()).save_to(&path).unwrap();

        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["spaces"][0]["space_url"], origin);
        assert_eq!(
            saved["spaces"][0]["direct"]["endpoint_id"],
            target.endpoint_id
        );
        assert_eq!(
            saved["spaces"][0]["direct"]["relay_url"],
            "https://relay.example.com"
        );
        assert!(saved["spaces"][0].get("bridge").is_none(), "{saved}");
        assert_eq!(saved["spaces"][0]["space_key"], origin);

        let loaded = Pairings::load_from(&path).unwrap();
        assert_eq!(loaded.spaces(), std::slice::from_ref(&config));
        let saved_target = loaded.spaces()[0].direct.as_ref().unwrap();
        let restored = direct_target_from_saved(saved_target);
        assert_eq!(restored.endpoint_id, target.endpoint_id);
        assert_eq!(restored.hints, target.hints);
        assert_eq!(restored.relay_url, target.relay_url);
        assert_eq!(restored.ca_sha256, target.ca_sha256);
        assert_eq!(restored.qad_port, target.qad_port);
        assert_eq!(restored.relay_token, target.relay_token);
        assert_eq!(restored.cookie_name, target.cookie_name);
        assert!(restored.is_usable());

        // A direct record whose saved origin is not its target's canonical
        // origin is refused instead of serving another Space.
        let mut mismatched = config.clone();
        mismatched.space_url = "https://other.p2p.neha.invalid".to_owned();
        mismatched.space_key = "https://other.p2p.neha.invalid".to_owned();
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "version": 2,
                "spaces": [mismatched],
            }))
            .unwrap(),
        )
        .unwrap();
        let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
        assert!(error.contains("direct target does not match"), "{error}");
    }

    #[test]
    fn a_renewed_relay_grant_replaces_only_the_grant_of_its_pairing() {
        let identity = P2pIdentity::generate();
        let (computer_code, _) = code(&identity, true);
        let target = target_for(&computer_code);
        let origin = target.peer_origin();
        let config = Config {
            space_key: space_key_for(&origin).unwrap(),
            space_url: origin.clone(),
            computer: COMPUTER.to_owned(),
            token: "machine-token".to_owned(),
            workspace: PathBuf::from("/workspaces/direct"),
            max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
            direct: Some(saved_direct_target(&target)),
            bridge: None,
            trust_space_builds: false,
            max_background_processes_pinned: false,
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("computer.json");
        Pairings::single(config.clone()).save_to(&path).unwrap();

        let renewed = "neha-grant/1:renewed";
        Pairings::save_direct_relay_token_at(&path, &config.space_key, renewed).unwrap();
        let mut expected = config.clone();
        expected.direct.as_mut().unwrap().relay_token = Some(renewed.to_owned());
        let expected = [expected];
        assert_eq!(Pairings::load_from(&path).unwrap().spaces(), expected);

        // A pairing the table no longer holds changes nothing.
        let error =
            Pairings::save_direct_relay_token_at(&path, "https://other.p2p.neha.invalid", renewed)
                .unwrap_err();
        assert!(
            format!("{error:#}").contains("no longer saved"),
            "{error:#}"
        );
        assert_eq!(Pairings::load_from(&path).unwrap().spaces(), expected);
    }

    #[test]
    fn a_pending_direct_pairing_is_private_and_resumed_by_the_same_exchange() {
        let directory = tempfile::tempdir().unwrap();
        let path = pending_direct_path_in(directory.path());
        assert!(path.ends_with("pending_direct_pair.json"));
        assert!(PendingDirectPair::load_from(&path).unwrap().is_none());

        let identity = P2pIdentity::generate();
        let (computer_code, computer_text) = code(&identity, true);
        let origin = peer_origin_from_code(&computer_code);
        let first =
            pending_direct_for(&path, &computer_text, &origin, "/workspaces/a", "pluto").unwrap();
        assert_eq!(first.version, 1);
        assert_eq!(first.code, computer_text);
        assert_eq!(first.space_url, origin);
        assert_eq!(first.machine, "pluto");
        assert_eq!(first.name, "pluto");
        assert_eq!(first.workspace, "/workspaces/a");
        assert!(!first.request_id.is_empty() && first.request_id.len() <= 128);
        assert!(crate::client::is_pairing_token(&first.credential));
        assert!(!format!("{first:?}").contains(&computer_text));
        assert!(!format!("{first:?}").contains(&first.credential));

        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["version"], 1);
        assert_eq!(saved["code"], computer_text);
        assert_eq!(saved["space_url"], origin);
        assert_eq!(saved["request_id"], first.request_id);
        assert_eq!(saved["credential"], first.credential);
        assert_eq!(saved["machine"], "pluto");
        assert_eq!(saved["name"], "pluto");
        assert_eq!(saved["workspace"], "/workspaces/a");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "the pending direct pairing is private to the machine user"
            );
        }

        // The same code, Space, and Workspace resume the same exchange without
        // rewriting the file, so a retry sends the identical pairing frame.
        let bytes = std::fs::read(&path).unwrap();
        let resumed =
            pending_direct_for(&path, &computer_text, &origin, "/workspaces/a", "pluto").unwrap();
        assert_eq!(resumed, first);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        // Another code or Workspace starts a new exchange.
        let (other_code, other_text) = code(&identity, true);
        let other_origin = peer_origin_from_code(&other_code);
        let mut current = first;
        for (code, space_url, workspace) in [
            (other_text.as_str(), other_origin.as_str(), "/workspaces/a"),
            (computer_text.as_str(), origin.as_str(), "/workspaces/b"),
        ] {
            let next = pending_direct_for(&path, code, space_url, workspace, "pluto").unwrap();
            assert_ne!(next.request_id, current.request_id);
            assert_ne!(next.credential, current.credential);
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["request_id"], next.request_id);
            assert_eq!(saved["credential"], next.credential);
            current = next;
        }
    }

    #[test]
    fn a_pending_direct_pairing_that_cannot_be_resumed_is_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let path = pending_direct_path_in(directory.path());
        let identity = P2pIdentity::generate();
        let (computer_code, computer_text) = code(&identity, true);
        let origin = peer_origin_from_code(&computer_code);
        let good =
            pending_direct_for(&path, &computer_text, &origin, "/workspaces/a", "pluto").unwrap();
        let mutated = |field: &str, value: serde_json::Value| {
            let mut document = serde_json::to_value(&good).unwrap();
            document[field] = value;
            document.to_string()
        };
        let (_, device_text) = code(&identity, false);
        let documents = [
            "not json at all".to_owned(),
            serde_json::json!({"version": 1}).to_string(),
            mutated("version", serde_json::json!(2)),
            mutated("credential", serde_json::json!("short")),
            mutated("request_id", serde_json::json!(" previous-request ")),
            mutated("request_id", serde_json::json!("")),
            mutated("request_id", serde_json::json!("a".repeat(129))),
            mutated("workspace", serde_json::json!(" ")),
            mutated("machine", serde_json::json!("")),
            mutated("name", serde_json::json!(" ")),
            mutated("code", serde_json::json!(device_text)),
            mutated("code", serde_json::json!("neha-connect/1:not-base64!")),
            mutated(
                "space_url",
                serde_json::json!("https://other.p2p.neha.invalid"),
            ),
        ];
        for document in documents {
            std::fs::write(&path, &document).unwrap();
            assert!(
                PendingDirectPair::load_from(&path).unwrap().is_none(),
                "{document}"
            );

            // Pairing replaces the unusable file instead of refusing to run.
            let pending =
                pending_direct_for(&path, &computer_text, &origin, "/workspaces/a", "pluto")
                    .unwrap();
            assert_eq!(pending.code, computer_text);
            assert_eq!(pending.workspace, "/workspaces/a");
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["request_id"], pending.request_id);
            assert_eq!(saved["credential"], pending.credential);
        }
    }
}

#[cfg(test)]
mod remote_pairing_tests {
    use std::time::Duration;

    use crate::client::StartedPairing;

    use super::wait_for_remote_approval_with_sleep;

    /// Serves a poll that fails once, reports pending once, then approves.
    async fn flaky_pairing() -> String {
        use std::sync::{Arc, Mutex};

        use axum::Json;
        use axum::Router;
        use axum::extract::State;
        use axum::http::StatusCode;
        use axum::response::{IntoResponse as _, Response};
        use axum::routing::post;

        async fn poll(
            State(polls): State<Arc<Mutex<usize>>>,
            Json(_): Json<serde_json::Value>,
        ) -> Response {
            let mut polls = polls.lock().unwrap();
            *polls += 1;
            match *polls {
                1 => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                2 => Json(serde_json::json!({"state": "pending"})).into_response(),
                _ => Json(serde_json::json!({
                    "state": "approved",
                    "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
                }))
                .into_response(),
            }
        }

        let app = Router::new()
            .route("/api/computers/pair/{device}", post(poll))
            .with_state(Arc::new(Mutex::new(0_usize)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("the fake Space listens");
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        base
    }

    #[tokio::test]
    async fn a_transient_poll_failure_is_retried_until_approval() {
        let space = flaky_pairing().await;
        let started = StartedPairing {
            device: "device-1".to_owned(),
            code: "ABCDEFGH".to_owned(),
            expires_in: 30,
            interval: 1,
        };

        let mut sleeps = Vec::new();
        let approved =
            wait_for_remote_approval_with_sleep(&space, &started, "poll-secret", |wait| {
                sleeps.push(wait);
                std::future::ready(())
            })
            .await
            .expect("a failed poll must not lose a later approval");

        assert_eq!(approved, "01890a5d-ac96-774b-bcce-b302099a8057");
        assert_eq!(sleeps, [Duration::from_secs(1), Duration::from_secs(1)]);
    }
}
