//! Shared SSH Computer wire and status types.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How an SSH Computer's last connection attempt ended in this Space process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
#[serde(rename_all = "snake_case")]
pub enum SshStatus {
    /// The Space holds no connection and can dial when work needs one.
    Ready,
    /// The Space holds an open, authenticated connection.
    Connected,
    /// The last attempt failed. The sentence names the failure and no
    /// credential.
    Unreachable(String),
}

/// What an SSH probe learned about a host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct SshProbeResult {
    /// Whether the host answered.
    pub reachable: bool,
    /// The host key fingerprint in OpenSSH form, when the host answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host_key_fingerprint: Option<String>,
    /// The host key algorithm, such as `ssh-ed25519`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub key_type: Option<String>,
    /// The sign-in methods the server offers, such as `publickey` and
    /// `password`.
    pub methods: Vec<String>,
    /// Whether the credential signed in.
    pub auth_ok: bool,
    /// Whether the SFTP subsystem opened.
    pub sftp_ok: bool,
    /// The default directory the SFTP session reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_cwd: Option<String>,
    /// Why the probe stopped, in a sentence that names no credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}
