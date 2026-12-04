//! The v1.4.0 native CLI. Each invocation owns its process tree and returns one JSON envelope.
use serde::Deserialize;
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;

pub(super) const VERSION: &str = "1.4.0";
const MAX_BYTES: u64 = 1024 * 1024;

/// Detects damage to the native installation before running its status probe.
/// The installer creates the receipt from the verified release archive inside
/// the daemon's protected configuration directory.
pub(super) async fn verify_installation(binary: &Path) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    const INVALID: &str = "unsupported: reinstall the verified agent-desktop package";
    let directory = binary.parent().ok_or(INVALID)?;
    let files: &[&str] = if cfg!(windows) {
        &["agent-desktop.exe"]
    } else if cfg!(target_os = "macos") {
        &["agent-desktop", "agent-desktop-macos-helper"]
    } else {
        &["agent-desktop", "agent-desktop-linux-clipboard-owner"]
    };
    let receipt = tokio::fs::read_to_string(directory.join("SHA256SUMS"))
        .await
        .map_err(|_| INVALID)?;
    if receipt.lines().count() != files.len() {
        return Err(INVALID.into());
    }
    for file in files {
        let path = directory.join(file);
        if !tokio::fs::symlink_metadata(&path)
            .await
            .is_ok_and(|m| m.is_file() && m.len() < 64 * 1024 * 1024)
        {
            return Err(INVALID.into());
        }
        let content = tokio::fs::read(&path).await.map_err(|_| INVALID)?;
        let digest = Sha256::digest(content);
        let mut line = String::with_capacity(64 + 2 + file.len());
        use std::fmt::Write as _;
        for byte in digest {
            write!(line, "{byte:02x}").unwrap();
        }
        write!(line, "  {file}").unwrap();
        if !receipt.lines().any(|entry| entry == line) {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

#[cfg(unix)]
struct Group(i32);
#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: process_group(0) made the live child's PID its own group ID.
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

#[derive(Deserialize)]
struct Envelope {
    version: String,
    command: String,
    ok: bool,
    data: Option<Value>,
    error: Option<Value>,
}

pub(super) async fn call(
    binary: &Path,
    home: &Path,
    args: &[&str],
    text: Option<&str>,
) -> Result<Value, String> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .env("AGENT_DESKTOP_HOME", home)
        .env_remove("AGENT_DESKTOP_SESSION")
        .env_remove("AGENT_DESKTOP_AGENT_ID")
        .env_remove("AGENT_DESKTOP_MACOS_HELPER_PATH")
        .stdin(if text.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    let job = {
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        crate::win32::JobObject::create().ok_or("unsupported: cannot contain desktop driver")?
    };
    let mut child = command
        .spawn()
        .map_err(|e| format!("unsupported: cannot start agent-desktop {VERSION}: {e}"))?;
    let pid = child.id().ok_or("desktop driver exited before launch")?;
    #[cfg(unix)]
    let _group = Group(i32::try_from(pid).map_err(|_| "invalid driver pid")?);
    #[cfg(windows)]
    {
        let handle = child.raw_handle().ok_or("missing desktop driver handle")?;
        // SAFETY: the suspended child owns this valid process handle until wait.
        if !unsafe { job.assign(handle) } || !crate::win32::JobObject::resume_suspended_child(pid) {
            return Err("unsupported: cannot start contained desktop driver".into());
        }
    }
    let output = tokio::time::timeout(Duration::from_secs(8), async {
        if let Some(text) = text {
            let mut input = child.stdin.take().ok_or("driver stdin unavailable")?;
            input
                .write_all(text.as_bytes())
                .await
                .map_err(|e| e.to_string())?;
        }
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .ok_or("driver output unavailable")?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("desktop response too large".to_owned());
        }
        let status = child.wait().await.map_err(|e| e.to_string())?;
        let reply: Envelope =
            serde_json::from_slice(&bytes).map_err(|_| "invalid desktop driver response")?;
        if reply.version != "2.7" || reply.command != args[0] {
            return Err("unexpected desktop driver response".into());
        }
        if !reply.ok || !status.success() {
            let error = reply.error.unwrap_or_default();
            return Err(format!(
                "agent-desktop {}: {} ({})",
                args[0],
                error["code"].as_str().unwrap_or("FAILED"),
                error
                    .pointer("/disposition/delivery")
                    .and_then(Value::as_str)
                    .unwrap_or("delivery unknown")
            ));
        }
        reply
            .data
            .ok_or_else(|| "missing desktop driver data".into())
    })
    .await;
    output.map_err(|_| "desktop driver timed out; delivery unknown".to_owned())?
}
