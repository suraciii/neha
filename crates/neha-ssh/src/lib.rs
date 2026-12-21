//! SSH Computers: hosts the Space reaches itself, with no process installed.
//!
//! The Space dials an SSH Computer and keeps the connection in [`SshPool`].
//! Every action runs through a fresh channel on that connection: there is no
//! persistent shell, no PTY, and no directory the Space creates on the host.
//! The host key is pinned to the fingerprint the owner confirmed, so a
//! connection to any other key is refused before a credential is sent.
//!
//! A credential lives sealed in the Space's credential store under
//! `ssh:<computer>` and is opened only while a connection is being made. It is
//! never in the Record, a command result, a log line, or a remote environment.
//! The outbound policy in [`neha_net::net`] decides which addresses may be
//! dialed, so a Space that reaches public hosts only cannot be pointed at a
//! private network.
//!
//! A read-only SSH Computer refuses to run or write here as well as in the
//! approval gate; [`read_only_refusal`] is the one rule both call.

mod exec;
mod handler;
mod pool;
mod runtime;

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod mock;

#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use neha::id::Id;
use neha::record::SshComputerConfig;
use neha::surface::SshAuthInput;
use neha_net::net::{OutboundAllowEntry, SecurityPolicy, validate_outbound_host};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

pub use neha::ssh::SshStatus;
pub use pool::SshPool;
pub use runtime::SshRuntime;

/// The Deployment's egress policy as this Space's SSH client applies it.
///
/// One value decides every dial the Space makes to an SSH host: which private
/// addresses are reachable, which ones the Operator named, and whether the
/// Deployment delegates tenant egress to an HTTP proxy an SSH connection
/// cannot use.
#[derive(Clone)]
pub struct SshEgress {
    /// Whether a private or loopback address may be reached at all.
    pub allow_private: bool,
    /// The private addresses the Operator named as reachable.
    pub allowlist: Arc<[OutboundAllowEntry]>,
    /// Whether tenant egress is delegated to an HTTP proxy.
    pub proxy_delegated: bool,
}

impl SshEgress {
    /// The policy a test fixture gives a Space that reaches loopback peers.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    #[must_use]
    pub fn private_for_test() -> Self {
        Self {
            allow_private: true,
            allowlist: Arc::from([]),
            proxy_delegated: false,
        }
    }

    /// Reads the policy one Space runs under.
    #[must_use]
    pub fn of(security: &SecurityPolicy) -> Self {
        Self {
            allow_private: security.allow_private_endpoints,
            allowlist: Arc::clone(&security.outbound_allowlist),
            proxy_delegated: security.outbound_proxy.is_some(),
        }
    }
}

/// Why an action is refused once its SSH Computer's settings or credential
/// changed after its Run began.
///
/// The pool owns the sentence and the generation that decides it. The Run
/// engine reads the same text here so a stale dispatch is refused with the
/// words every other layer already uses.
pub const CHANGED_AFTER_START: &str = pool::CHANGED_AFTER_START;

/// Why an approved action is refused when its SSH Computer changed while its
/// approval waited.
///
/// A card records [`settings_digest`] of the settings it was made for; dispatch
/// compares that digest with the Computer as it is then. A changed default
/// directory, endpoint, pinned fingerprint, credential kind, or read-only
/// setting means the User answered for a machine the action no longer reaches
/// as it was shown.
pub const APPROVAL_SETTINGS_CHANGED: &str = "the SSH Computer changed while its approval waited, so the approved action was not run; ask again";

/// The credential an SSH Computer signs in with. Its Debug form names no secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshSecret {
    /// A private key, with the passphrase that decrypts it when it is encrypted.
    PrivateKey {
        /// The private key in OpenSSH or PEM form.
        private_key: String,
        /// The passphrase that decrypts the key, when it is encrypted.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        passphrase: Option<String>,
    },
    /// A password.
    Password {
        /// The password that signs in.
        password: String,
    },
}

impl std::fmt::Debug for SshSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PrivateKey { .. } => formatter.write_str("PrivateKey(<redacted>)"),
            Self::Password { .. } => formatter.write_str("Password(<redacted>)"),
        }
    }
}

impl Drop for SshSecret {
    fn drop(&mut self) {
        match self {
            Self::PrivateKey {
                private_key,
                passphrase,
            } => {
                private_key.zeroize();
                if let Some(passphrase) = passphrase {
                    passphrase.zeroize();
                }
            }
            Self::Password { password } => password.zeroize(),
        }
    }
}

/// Reads the sealed SSH credential of one Computer.
///
/// The connection pool opens a credential only while a connection is being
/// made. The Space's credential store implements this narrow seam, so the
/// pool never depends on how credentials are sealed or stored.
pub trait SshCredentialStore: Send + Sync {
    /// Opens one SSH Computer's stored credential.
    ///
    /// An absent row means the Computer has no stored credential. The value is
    /// decoded only when a connection is made and is dropped right after.
    fn ssh_credential<'a>(
        &'a self,
        computer: Id,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SshSecret>, String>> + Send + 'a>>;
}

/// The largest private key a create or update accepts.
const MAX_PRIVATE_KEY_BYTES: usize = 64 * 1024;
/// The largest password a create or update accepts.
const MAX_PASSWORD_BYTES: usize = 1024;

/// One SSH Computer as the Space reaches it: its id and everything the record
/// says about it.
#[derive(Clone)]
pub struct SshTarget {
    /// The Computer.
    pub computer: Id,
    /// The recorded connection settings.
    pub config: SshComputerConfig,
    /// The default remote directory; empty uses the login directory.
    pub workspace: String,
}

/// The credential-side input of a probe.
pub struct SshProbeInput<'a> {
    /// The host to dial.
    pub host: &'a str,
    /// The TCP port to dial.
    pub port: u16,
    /// The account that signs in.
    pub username: &'a str,
    /// The credential to test; absent stops after the host key.
    pub auth: Option<&'a SshSecret>,
    /// The fingerprint the caller confirmed; absent stops before credentials.
    pub host_key_fingerprint: Option<&'a str>,
}

/// How an SSH attempt failed.
///
/// The runtime maps a refusal to a failed action, a timeout to a timed-out
/// action, and a lost connection to an unknown one.
#[derive(Debug)]
pub(crate) enum SshError {
    /// The attempt was refused before or during setup: a policy, a host key,
    /// a credential, or an address that never answered.
    Refused(String),
    /// The command ran past its time limit and was interrupted.
    // The exec loop renders a timeout while it still has the output to show;
    // this variant states the same mapping for a caller that owns no output.
    #[allow(dead_code)]
    TimedOut(String),
    /// The connection went away while the command was running.
    Lost(String),
}

impl SshError {
    /// The sentence a person reads.
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Refused(message) | Self::TimedOut(message) | Self::Lost(message) => message,
        }
    }
}

impl fmt::Display for SshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

/// Validates recorded settings before an SSH Computer is created or changed.
///
/// # Errors
///
/// Returns the sentence naming the first invalid setting.
pub fn validate_settings(
    host: &str,
    port: u16,
    username: &str,
    host_key_fingerprint: &str,
) -> Result<(), String> {
    validate_probe_settings(host, port, username)?;
    validate_fingerprint(host_key_fingerprint)
}

/// Validates the parts of a probe that need no host key.
#[doc(hidden)]
pub fn validate_probe_settings(host: &str, port: u16, username: &str) -> Result<(), String> {
    validate_outbound_host(host).map_err(|error| error.to_string())?;
    if port == 0 {
        return Err("the port must be between 1 and 65535".to_owned());
    }
    if username.is_empty() || username.len() > 128 {
        return Err("the username must be between 1 and 128 bytes".to_owned());
    }
    if username
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err("the username contains whitespace or control characters".to_owned());
    }

    Ok(())
}

/// Checks an OpenSSH `SHA256:<base64-without-padding>` fingerprint.
fn validate_fingerprint(fingerprint: &str) -> Result<(), String> {
    use base64::Engine as _;

    let encoded = fingerprint
        .strip_prefix("SHA256:")
        .ok_or_else(|| "the host key fingerprint must look like SHA256:<base64>".to_owned())?;
    let decoded = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(encoded)
        .map_err(|_| "the host key fingerprint must look like SHA256:<base64>".to_owned())?;
    if decoded.len() != 32 || encoded.len() != 43 {
        return Err("the host key fingerprint must look like SHA256:<base64>".to_owned());
    }

    Ok(())
}

/// Returns the stable digest of the SSH settings one approval card was made
/// for.
///
/// A card about a write or an execution on an SSH Computer records this
/// digest; dispatch compares it with the digest of the state as it is then, so
/// an answer can only run on the machine the User saw. The computer's default
/// remote directory is part of it because a relative path resolves against
/// that directory, and `read_only` is part of it because the card's offer
/// depends on it.
///
/// Every setting is length-prefixed before it is hashed, so no two settings
/// lists can produce the same bytes from different values, and no map or field
/// order can change the result. The digest names the credential *kind*, never
/// the credential.
pub fn settings_digest(config: &SshComputerConfig, workspace: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"neha/ssh/approval-settings/v1\0");
    hash_setting(&mut hasher, &config.host);
    hasher.update(config.port.to_be_bytes());
    hash_setting(&mut hasher, &config.username);
    hash_setting(&mut hasher, &config.host_key_fingerprint);
    hash_setting(
        &mut hasher,
        match config.auth_kind {
            neha::record::SshAuthKind::PrivateKey => "private_key",
            neha::record::SshAuthKind::Password => "password",
        },
    );
    hasher.update([u8::from(config.read_only)]);
    hash_setting(&mut hasher, workspace);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The settings of one planned SSH Computer create that an approval pins.
///
/// The entry identifier binds the card to the exact Vault entry it planned
/// from, so a one-off entry that vanished and let a same-named persistent entry
/// shadow it cannot satisfy the approval.
pub struct PlannedSshSettings<'a> {
    /// The Vault entry the credential will be read from.
    pub entry: Id,
    /// The sealed generation of the Vault value the plan names.
    pub sealed: Option<Id>,
    /// The resolved host.
    pub host: &'a str,
    /// The resolved TCP port.
    pub port: u16,
    /// The resolved sign-in account.
    pub username: &'a str,
    /// The host key fingerprint the preflight probe observed.
    pub host_key_fingerprint: &'a str,
    /// The normalized default remote directory.
    pub workspace: &'a str,
    /// Who may use the Computer.
    pub sharing: neha::record::ComputerSharing,
    /// Whether the Space refuses every action that runs or writes there.
    pub read_only: bool,
}

/// Returns the stable digest of one planned SSH Computer create.
///
/// A card for `space_add_ssh_computer` records this digest; execution
/// recomputes it from the live Vault entry and endpoint before dialing, so a
/// credential, endpoint, workspace, sharing, or read-only change while the card
/// waited refuses the create instead of reaching another machine.
pub fn planned_settings_digest(settings: &PlannedSshSettings<'_>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"neha/ssh/planned-create-settings/v1\0");
    hash_setting(&mut hasher, &settings.entry.to_string());
    match settings.sealed {
        Some(sealed) => {
            hasher.update([1]);
            hash_setting(&mut hasher, &sealed.to_string());
        }
        None => hasher.update([0]),
    }
    hash_setting(&mut hasher, settings.host);
    hasher.update(settings.port.to_be_bytes());
    hash_setting(&mut hasher, settings.username);
    hash_setting(&mut hasher, settings.host_key_fingerprint);
    hash_setting(&mut hasher, settings.workspace);
    hash_setting(&mut hasher, settings.sharing.as_str());
    hasher.update([u8::from(settings.read_only)]);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Hashes one setting behind its length, so two adjacent values never run
/// together into the same bytes.
fn hash_setting(hasher: &mut Sha256, value: &str) {
    hasher.update((value.len() as u64).to_be_bytes());
    hasher.update(value.as_bytes());
}

/// Turns a command's credential into the sealed payload, checking that a
/// private key opens.
///
/// # Errors
///
/// Returns a sentence naming the problem; it never repeats the credential.
pub fn secret_from_input(auth: &SshAuthInput) -> Result<SshSecret, String> {
    match auth {
        SshAuthInput::PrivateKey {
            private_key,
            passphrase,
        } => {
            if private_key.len() > MAX_PRIVATE_KEY_BYTES {
                return Err(format!(
                    "the private key is larger than {MAX_PRIVATE_KEY_BYTES} bytes"
                ));
            }
            russh::keys::decode_secret_key(private_key, passphrase.as_deref()).map_err(
                |error| match error {
                    russh::keys::Error::KeyIsEncrypted => {
                        "the private key is encrypted; give its passphrase".to_owned()
                    }
                    _ if passphrase.is_some() => {
                        "the passphrase does not open the private key".to_owned()
                    }
                    _ => "the private key cannot be read".to_owned(),
                },
            )?;
            Ok(SshSecret::PrivateKey {
                private_key: private_key.clone(),
                passphrase: passphrase.clone(),
            })
        }
        SshAuthInput::Password { password } => {
            if password.is_empty() || password.len() > MAX_PASSWORD_BYTES {
                return Err(format!(
                    "the password must be between 1 and {MAX_PASSWORD_BYTES} bytes"
                ));
            }
            Ok(SshSecret::Password {
                password: password.clone(),
            })
        }
    }
}

/// The one authority on what a read-only SSH Computer refuses.
///
/// `shell`, `write_file`, and `run_skill_script` run or write on the host, so
/// the approval gate and the runtime both ask this function.
pub fn read_only_refusal(tool: &str) -> Option<&'static str> {
    match tool {
        "shell" => Some("this SSH Computer is read-only, so shell is refused"),
        "write_file" => Some("this SSH Computer is read-only, so write_file is refused"),
        "run_skill_script" => {
            Some("this SSH Computer is read-only, so run_skill_script is refused")
        }
        "ssh_upgrade" => {
            Some("this SSH Computer is read-only, so it cannot be upgraded to a Local Computer")
        }
        _ => None,
    }
}
