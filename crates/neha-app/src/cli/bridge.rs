//! `neha bridge`: the local loopback bridge Desktop keeps for one direct Space.
//!
//! The command pairs a Client device with a connect code on first start, saves
//! the resulting direct target to a state file, starts the bridge, and writes a
//! private descriptor the shell can read. On later starts it reuses the state
//! file; the shell keeps the Host session cookie itself.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Args;

use crate::client::write_private;
use crate::direct::{self, DirectTarget};

/// The internal bridge options.
#[derive(Args)]
pub(super) struct Bridge {
    /// File holding the one-time direct connect code or mixed connect link.
    #[arg(long, value_name = "PATH")]
    connect_code_file: Option<PathBuf>,
    /// File holding the saved direct target from an earlier pairing.
    #[arg(long, value_name = "PATH")]
    state_file: Option<PathBuf>,
    /// Where to write the private bridge descriptor for the desktop shell.
    #[arg(long, value_name = "PATH")]
    descriptor_file: PathBuf,
    /// The device name shown in the Space's paired devices.
    #[arg(long, default_value = "Neha Desktop")]
    device_name: String,
}

/// Runs the local bridge until the shell stops it.
pub(super) async fn run(command: Bridge) -> Result<()> {
    if command.connect_code_file.is_none() && command.state_file.is_none() {
        bail!("pass --connect-code-file or --state-file");
    }
    let (target, token, account) = if let Some(path) = &command.connect_code_file {
        let raw = read_private_text(path, 16 * 1024)?;
        let text = direct::extract_connect_code(&raw)
            .context("the connect code file does not contain a neha-connect/1: code")?;
        let code = neha_p2p::ConnectCodeV1::decode(&text)
            .context("the direct connect code is not valid or has expired")?;
        if code.computer_pair {
            bail!("this code pairs a Remote Local Computer; use `neha computer pair --connect`");
        }
        let outcome =
            direct::pair_with_code(&code, false, &command.device_name, None, None, None, None)
                .await
                .context("the Space refused the direct pairing")?;
        let token = outcome
            .token
            .context("the Space did not issue a session for this device")?;
        let account = outcome
            .account
            .context("the Space did not return the signed-in account")?;
        let target = outcome.direct;
        write_private_json(&command.state_file_path()?, &target)?;
        (target, Some(token), Some(account))
    } else {
        let path = command.state_file.as_deref().expect("checked above");
        let target: DirectTarget = serde_json::from_slice(
            &std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?,
        )
        .context("the direct target state file is corrupt")?;
        (target, None, None)
    };
    let bridge = direct::install_bridge(&target)
        .await
        .context("the local bridge could not start")?;
    let descriptor = serde_json::json!({
        "version": 1,
        "url": bridge.url,
        "gate_cookie": bridge.gate_cookie,
        "peer_origin": bridge.peer_origin,
        "cookie_name": target.cookie_name,
        "token": token,
        "account": account,
        "space": {
            "id": target.space_id,
            "address": target.space_address,
            "name": target.space_name,
        },
        "direct": target,
    });
    write_private(
        &command.descriptor_file,
        &serde_json::to_vec_pretty(&descriptor)?,
    )
    .with_context(|| {
        format!(
            "cannot write the bridge descriptor {}",
            command.descriptor_file.display()
        )
    })?;
    let mut stop =
        neha_computer::signals::Stop::install().context("cannot listen for a stop signal")?;
    // A stop signal (Ctrl-C, SIGTERM) ends the bridge. The desktop shell kills
    // the child; no secret is printed to stdout.
    let _ = stop.wait().await;
    Ok(())
}

impl Bridge {
    fn state_file_path(&self) -> Result<PathBuf> {
        if let Some(path) = &self.state_file {
            return Ok(path.clone());
        }
        let descriptor = &self.descriptor_file;
        let name = descriptor
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("bridge.json");
        Ok(descriptor.with_file_name(format!("{name}.state")))
    }
}

fn read_private_text(path: &Path, limit: usize) -> Result<String> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    if text.len() > limit {
        bail!("{} is too large", path.display());
    }
    Ok(text.trim().to_owned())
}

fn write_private_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    write_private(path, &serde_json::to_vec(value)?)
        .with_context(|| format!("cannot write {}", path.display()))
}
