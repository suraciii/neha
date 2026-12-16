//! Pure SSH Computer planning rules shared by Run authorization and the
//! management delivery layer.
//!
//! Resolving a call against its Vault entry's public metadata, normalizing its
//! workspace, and pinning the host key before a card is offered are all rules
//! of the call itself; they read state or probe through the SSH adapter and
//! never touch a command plane.

use neha::id::Id;
use neha::record::ComputerSharing;
use neha_loop::tools::AddSshComputerArguments;

use crate::bot::error::BotError;

/// The resolved endpoint and settings one SSH Computer create was planned for.
#[derive(Clone, Debug)]
pub(crate) struct SshCreateTarget {
    /// The Vault entry the credential is read from.
    pub(crate) entry: Id,
    /// The sealed generation the planned Vault value names.
    pub(crate) sealed: Option<Id>,
    /// The Run a one-off entry belongs to; `None` for a persistent entry.
    pub(crate) ephemeral_run: Option<Id>,
    /// The trimmed Computer name.
    pub(crate) name: String,
    /// The resolved host.
    pub(crate) host: String,
    /// The resolved TCP port.
    pub(crate) port: u16,
    /// The resolved sign-in account.
    pub(crate) username: String,
    /// The normalized default remote directory; empty uses the login directory.
    pub(crate) workspace: String,
    /// Who may use the Computer.
    pub(crate) sharing: ComputerSharing,
    /// Whether the Space refuses every action that runs or writes there.
    pub(crate) read_only: bool,
}

/// The pinned host key and settings digest an `space_add_ssh_computer` card
/// records and its execution compares against.
#[derive(Clone, Debug)]
pub(crate) struct SshCreatePlan {
    /// The endpoint and settings the card was made for.
    pub(crate) target: SshCreateTarget,
    /// The host key fingerprint the preflight probe observed.
    pub(crate) host_key_fingerprint: String,
    /// The digest binding the entry, endpoint, pin, and settings.
    pub(crate) settings_digest: String,
}

/// Resolves one `space_add_ssh_computer` call against the Vault entry's public
/// metadata without opening its ciphertext.
///
/// Explicit endpoint arguments must agree with the values the Vault entry
/// stores; an omitted one takes the entry's value, and a missing port defaults
/// to 22. The name is trimmed and the workspace normalized exactly as the
/// create command will record them. A non-SSH, passphrase-only, missing, or
/// unavailable entry is refused before any card is offered.
pub(crate) fn ssh_create_target(
    state: crate::state::StateRef<'_>,
    acting: Id,
    bot: Id,
    run: Id,
    arguments: &AddSshComputerArguments,
) -> Result<SshCreateTarget, BotError> {
    let credential =
        crate::vault::usable_ssh_credential(state, acting, bot, run, &arguments.credential)
            .map_err(BotError::invalid_argument)?;
    let name = arguments.name.trim().to_owned();
    if name.is_empty() {
        return Err(BotError::invalid_argument("a Computer needs a name"));
    }
    if name.chars().count() > 64 {
        return Err(BotError::invalid_argument(
            "a Computer name is at most 64 characters",
        ));
    }
    let workspace = normalize_ssh_workspace(arguments.workspace.as_deref().unwrap_or(""))?;
    let host = resolve_ssh_endpoint(
        "host",
        arguments.host.as_deref(),
        credential.host.as_deref(),
        &arguments.credential,
    )?;
    let username = resolve_ssh_endpoint(
        "username",
        arguments.username.as_deref(),
        credential.username.as_deref(),
        &arguments.credential,
    )?;
    let port = match (arguments.port, credential.port) {
        (Some(port), Some(stored)) if port != stored => {
            return Err(BotError::invalid_argument(format!(
                "the Vault entry {:?} is for port {stored}; omit port or pass the same value",
                arguments.credential
            )));
        }
        (Some(port), _) => port,
        (None, Some(stored)) => stored,
        (None, None) => 22,
    };
    if port == 0 {
        return Err(BotError::invalid_argument(
            "the port must be between 1 and 65535",
        ));
    }
    Ok(SshCreateTarget {
        entry: credential.entry,
        sealed: credential.sealed,
        ephemeral_run: credential.ephemeral_run,
        name,
        host,
        port,
        username,
        workspace,
        sharing: arguments.sharing,
        read_only: arguments.read_only,
    })
}

/// Resolves one endpoint setting from an explicit argument or the Vault entry.
fn resolve_ssh_endpoint(
    what: &str,
    explicit: Option<&str>,
    stored: Option<&str>,
    entry_name: &str,
) -> Result<String, BotError> {
    let explicit = explicit.map(str::trim).filter(|value| !value.is_empty());
    match (explicit, stored) {
        (Some(declared), Some(stored)) if declared != stored => {
            Err(BotError::invalid_argument(format!(
                "the Vault entry {entry_name:?} is for {what} {stored:?}; omit {what} or pass the same value"
            )))
        }
        (Some(declared), _) => Ok(declared.to_owned()),
        (None, Some(stored)) => Ok(stored.to_owned()),
        (None, None) => Err(BotError::invalid_argument(format!(
            "the Vault entry {entry_name:?} names no {what}; give {what} with the call"
        ))),
    }
}

/// Normalizes the default remote directory an SSH Computer records.
pub(crate) fn normalize_ssh_workspace(workspace: &str) -> Result<String, BotError> {
    if workspace.len() > 4096 {
        return Err(BotError::invalid_argument(
            "the default remote directory must be at most 4096 bytes",
        ));
    }
    if workspace.chars().any(char::is_control) {
        return Err(BotError::invalid_argument(
            "the default remote directory cannot contain control characters",
        ));
    }
    let workspace = workspace.trim();
    if workspace.is_empty() {
        return Ok(String::new());
    }
    neha::folder::normalize_folder_for(workspace, neha::folder::PathStyle::Posix).map_err(|error| {
        BotError::invalid_argument(format!("the default remote directory {}", error.reason()))
    })
}

/// Returns the planned-settings digest for one resolved target and pinned key.
pub(crate) fn planned_digest(target: &SshCreateTarget, host_key_fingerprint: &str) -> String {
    crate::ssh::planned_settings_digest(&crate::ssh::PlannedSshSettings {
        entry: target.entry,
        sealed: target.sealed,
        host: &target.host,
        port: target.port,
        username: &target.username,
        host_key_fingerprint,
        workspace: &target.workspace,
        sharing: target.sharing,
        read_only: target.read_only,
    })
}

/// Probes an SSH host without a credential and pins the host key it presents.
///
/// The deployment's SSH egress policy and outbound address resolution run
/// before the probe so an unreachable or forbidden address refuses the card
/// with the same sentence the create command answers. No secret is read.
pub(crate) async fn preflight_ssh_create(
    ssh: &crate::ssh::SshPool,
    security: &crate::net::SecurityPolicy,
    target: &SshCreateTarget,
) -> Result<SshCreatePlan, BotError> {
    if let Some(refusal) = ssh.dial_refusal() {
        return Err(BotError::invalid_argument(refusal));
    }
    crate::net::resolve_outbound_tcp(
        &target.host,
        target.port,
        security.allow_private_endpoints,
        &security.outbound_allowlist,
    )
    .await
    .map_err(|error| BotError::invalid_argument(error.to_string()))?;
    let probe = ssh
        .probe(
            None,
            None,
            crate::ssh::SshProbeInput {
                host: &target.host,
                port: target.port,
                username: &target.username,
                auth: None,
                host_key_fingerprint: None,
            },
        )
        .await
        .map_err(BotError::invalid_argument)?;
    if !probe.reachable {
        let reason = probe
            .error
            .unwrap_or_else(|| format!("cannot reach {}:{}", target.host, target.port));
        return Err(BotError::invalid_argument(reason));
    }
    if let Some(error) = probe.error {
        return Err(BotError::invalid_argument(error));
    }
    let Some(host_key_fingerprint) = probe.host_key_fingerprint else {
        return Err(BotError::invalid_argument(format!(
            "{}:{} presented no host key fingerprint",
            target.host, target.port
        )));
    };
    crate::ssh::validate_settings(
        &target.host,
        target.port,
        &target.username,
        &host_key_fingerprint,
    )
    .map_err(BotError::invalid_argument)?;
    let settings_digest = planned_digest(target, &host_key_fingerprint);
    Ok(SshCreatePlan {
        target: target.clone(),
        host_key_fingerprint,
        settings_digest,
    })
}
