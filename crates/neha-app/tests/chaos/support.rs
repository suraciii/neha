use std::fs::File;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use futures_util::{SinkExt as _, StreamExt as _};
use neha::cluster::GatewaySignature;
use neha::id::Id;
use neha::record::Event;
use neha::seq::Seq;
use neha::surface::{ClientFrame, CommandCall, PROTOCOL_VERSION, ServerFrame};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Builds a signer reading the live clock for requests a real Gateway verifies.
fn live_signer(secret: &[u8]) -> GatewaySignature {
    GatewaySignature::with_clock_fn(
        secret.to_vec(),
        std::sync::Arc::new(neha_net::clock::unix_seconds_now),
    )
}

/// Removes Cluster and AWS configuration inherited from the test runner while
/// retaining ordinary process settings such as `PATH` and `HOME`.
fn isolate_env(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("NEHA_") || name.starts_with("AWS_") {
            command.env_remove(name.as_ref());
        }
    }
}

/// One real `neha serve` process and the evidence log it writes.
pub struct Process {
    child: Child,
    /// The bound loopback address.
    pub addr: SocketAddr,
    log: PathBuf,
}

impl Process {
    /// Starts a role and reads its readiness line instead of sleeping.
    pub fn start(
        binary: &Path,
        role: &'static str,
        env: &[(String, String)],
        log: PathBuf,
    ) -> Result<Self> {
        Self::start_with_port(binary, role, env, log, 0)
    }

    /// Starts a role on a previously selected loopback port.
    pub fn start_with_port(
        binary: &Path,
        role: &'static str,
        env: &[(String, String)],
        log: PathBuf,
        port: u16,
    ) -> Result<Self> {
        let port = port.to_string();
        let mut command = Command::new(binary);
        isolate_env(&mut command);
        command
            .args(["serve", "--role", role, "--port", &port])
            .env("NEHA_LOG", "info")
            .env("NEHA_LOG_FORMAT", "json")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command.spawn().context("spawn neha serve")?;
        let stdout = child.stdout.take().context("serve stdout")?;
        let stderr = child.stderr.take().context("serve stderr")?;
        let log_file = File::create(&log).context("create serve log")?;
        let stdout_log = log_file.try_clone().context("clone serve log")?;
        let (sender, receiver) = mpsc::channel();
        let stderr_thread = std::thread::spawn(move || {
            let mut output = log_file;
            let mut reader = BufReader::new(stderr);
            let _ = std::io::copy(&mut reader, &mut output);
        });
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut output = stdout_log;
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        // Let the stderr copier finish before callers read the log.
                        let _ = stderr_thread.join();
                        let _ = sender.send(Err("neha serve exited before readiness".to_owned()));
                        return;
                    }
                    Ok(_) if line.contains("listening on http://") => {
                        let address = line.split_whitespace().last().unwrap_or_default();
                        let _ = sender.send(Ok(address.to_owned()));
                        let _ = writeln!(output, "{line}");
                        let _ = std::io::copy(&mut reader, &mut output);
                        return;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let _ = sender.send(Err(error.to_string()));
                        return;
                    }
                }
            }
        });
        let address = receiver
            .recv_timeout(Duration::from_secs(20))
            .context("wait for serve readiness")
            .and_then(|result| result.map_err(|message| anyhow::anyhow!(message)))
            .map_err(|error| {
                anyhow::anyhow!(
                    "{error:#}\n{}",
                    std::fs::read_to_string(&log).unwrap_or_default()
                )
            })?;
        let addr = address
            .strip_prefix("http://")
            .context("serve printed no HTTP address")?
            .parse::<SocketAddr>()
            .context("serve printed an invalid address")?;
        Ok(Self { child, addr, log })
    }

    /// Starts an arbitrary `neha` subcommand, such as `computer worker`.
    pub fn start_command(
        binary: &Path,
        args: &[&str],
        env: &[(String, String)],
        log: PathBuf,
    ) -> Result<Self> {
        let mut command = Command::new(binary);
        isolate_env(&mut command);
        command
            .args(args)
            .env("NEHA_LOG", "info")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command.spawn().context("spawn neha command")?;
        let stdout = child.stdout.take().context("command stdout")?;
        let stderr = child.stderr.take().context("command stderr")?;
        let log_file = File::create(&log).context("create command log")?;
        let stdout_log = log_file.try_clone().context("clone command log")?;
        let stderr_thread = std::thread::spawn(move || {
            let mut output = log_file;
            let mut reader = BufReader::new(stderr);
            let _ = std::io::copy(&mut reader, &mut output);
        });
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut output = stdout_log;
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        // Let the stderr copier finish before callers read the log.
                        let _ = stderr_thread.join();
                        let _ = sender.send(Err("neha command exited before readiness".to_owned()));
                        return;
                    }
                    Ok(_) if line.contains("is starting") || line.contains("is running for") => {
                        let _ = sender.send(Ok(String::new()));
                        let _ = writeln!(output, "{line}");
                        let _ = std::io::copy(&mut reader, &mut output);
                        return;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        let _ = sender.send(Err(error.to_string()));
                        return;
                    }
                }
            }
        });
        receiver
            .recv_timeout(Duration::from_secs(20))
            .context("wait for command readiness")?
            .map_err(|message| anyhow::anyhow!(message))?;
        Ok(Self {
            child,
            addr: "127.0.0.1:0".parse().unwrap(),
            log,
        })
    }

    /// Returns the OS process id.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Returns whether the process has not exited.
    pub fn is_running(&mut self) -> Result<bool> {
        Ok(self
            .child
            .try_wait()
            .context("check neha process")?
            .is_none())
    }

    /// Returns this process's log for a setup failure.
    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Sends one Unix signal to the process.
    pub fn signal(&self, signal: &str) -> Result<()> {
        let status = Command::new("/bin/kill")
            .arg(format!("-{signal}"))
            .arg(self.pid().to_string())
            .status()
            .context("signal neha serve")?;
        if !status.success() {
            bail!("kill -{signal} {} failed", self.pid());
        }
        Ok(())
    }

    /// Waits for a signaled exit without assuming a fixed shutdown duration.
    pub fn wait(&mut self, timeout: Duration) -> Result<Option<ExitStatus>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().context("wait for neha serve")? {
                return Ok(Some(status));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stops a process and force-kills it only after the grace period.
    pub fn stop(&mut self) -> Result<()> {
        if self.child.try_wait().context("check neha serve")?.is_none() {
            self.signal("TERM")?;
            if self.wait(Duration::from_secs(10))?.is_none() {
                self.signal("KILL")?;
                self.wait(Duration::from_secs(2))?;
            }
        }
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// A command-session client that can enter through the Gateway or one Owner.
pub struct CommandClient {
    socket_url: String,
    token: String,
    direct_host: Option<String>,
    signature: Option<GatewaySignature>,
}

impl CommandClient {
    /// Connects through the Gateway at a Space subdomain.
    pub fn gateway(url: &str, token: String) -> Self {
        Self {
            socket_url: format!("{}/api/socket", url.replacen("http://", "ws://", 1)),
            token,
            direct_host: None,
            signature: None,
        }
    }

    /// Connects directly to one Owner with a valid internal Gateway signature.
    pub fn direct(addr: SocketAddr, token: String, secret: &[u8], host: String) -> Self {
        Self {
            socket_url: format!("ws://{addr}/api/socket"),
            token,
            direct_host: Some(host.clone()),
            signature: Some(live_signer(secret)),
        }
    }

    /// Runs one command and returns its result and committed cursor.
    pub async fn command(&self, command: CommandCall) -> Result<(Value, Option<Seq>)> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.command_with_id(Id::new(), command.clone()).await {
                Ok(result) => return Ok(result),
                Err(error) if Instant::now() < deadline && is_transient(&error.to_string()) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Runs one command with a caller-chosen id for fencing assertions.
    pub async fn command_with_id(
        &self,
        id: Id,
        command: CommandCall,
    ) -> Result<(Value, Option<Seq>)> {
        let mut socket = self.connect().await?;
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Command { id, command })?.into(),
            ))
            .await
            .context("send command")?;
        let mut committed = None;
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some(message) = socket.next().await {
                let message = message.context("command stream")?;
                let Message::Text(text) = message else {
                    continue;
                };
                match serde_json::from_str::<ServerFrame>(text.as_str()).context("decode frame")? {
                    ServerFrame::Committed { seq, .. } => committed = Some(seq),
                    ServerFrame::Confirmed { result, .. } => return Ok((result, committed)),
                    ServerFrame::Error { code, message, .. } => {
                        bail!("Space refused ({code:?}): {message}")
                    }
                    ServerFrame::ProtocolError { message, .. } => {
                        bail!("Space protocol error: {message}")
                    }
                    ServerFrame::Hello { .. }
                    | ServerFrame::Accepted { .. }
                    | ServerFrame::Event { .. }
                    | ServerFrame::Snapshot { .. }
                    | ServerFrame::Heartbeat { .. }
                    | ServerFrame::ComputerChanged { .. }
                    | ServerFrame::BackgroundProcessesChanged { .. }
                    | ServerFrame::DeferredWakeChanged { .. }
                    | ServerFrame::WindowPreviewsChanged { .. }
                    | ServerFrame::ReadStateChanged { .. } => {}
                }
            }
            bail!("the Space closed the command stream")
        })
        .await
        .context("command timed out")?
    }

    /// Reads one snapshot page after a cursor through the real socket surface.
    pub async fn events_after(&self, cursor: Seq, limit: usize) -> Result<Vec<Event>> {
        let mut socket = self.connect().await?;
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Subscribe {
                    id: Id::new(),
                    cursor: Some(cursor),
                    tail: false,
                    limit: Some(limit),
                })?
                .into(),
            ))
            .await
            .context("subscribe")?;
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some(message) = socket.next().await {
                let message = message.context("event stream")?;
                let Message::Text(text) = message else {
                    continue;
                };
                match serde_json::from_str::<ServerFrame>(text.as_str()).context("decode frame")? {
                    ServerFrame::Snapshot { events, .. } => return Ok(events),
                    ServerFrame::Error { code, message, .. } => {
                        bail!("event read refused ({code:?}): {message}")
                    }
                    ServerFrame::ProtocolError { message, .. } => {
                        bail!("event protocol error: {message}")
                    }
                    ServerFrame::Hello { .. }
                    | ServerFrame::Accepted { .. }
                    | ServerFrame::Committed { .. }
                    | ServerFrame::Confirmed { .. }
                    | ServerFrame::Event { .. }
                    | ServerFrame::Heartbeat { .. }
                    | ServerFrame::ComputerChanged { .. }
                    | ServerFrame::BackgroundProcessesChanged { .. }
                    | ServerFrame::DeferredWakeChanged { .. }
                    | ServerFrame::WindowPreviewsChanged { .. }
                    | ServerFrame::ReadStateChanged { .. } => {}
                }
            }
            bail!("the Space closed the event stream")
        })
        .await
        .context("event read timed out")?
    }

    async fn connect(&self) -> Result<Socket> {
        let mut request = self.socket_url.as_str().into_client_request()?;
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {}", self.token).parse()?);
        if let Some(host) = &self.direct_host {
            request.headers_mut().insert("host", host.parse()?);
        }
        if let Some(signature) = &self.signature {
            let host = self.direct_host.as_deref().context("direct Host")?;
            request.headers_mut().insert(
                "x-neha-gateway-signature",
                signature.sign("GET", "/api/socket", host).parse()?,
            );
        }
        let (mut socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::connect_async(request),
        )
        .await
        .context("WebSocket connect timed out")??;
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Hello {
                    version: PROTOCOL_VERSION,
                    capabilities: Vec::new(),
                    time_zone: Some("UTC".to_owned()),
                    release: None,
                })?
                .into(),
            ))
            .await
            .context("send hello")?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(message) = socket.next().await {
                let message = message.context("hello stream")?;
                let Message::Text(text) = message else {
                    continue;
                };
                if matches!(
                    serde_json::from_str::<ServerFrame>(text.as_str())?,
                    ServerFrame::Hello { .. }
                ) {
                    return Ok(());
                }
            }
            anyhow::bail!("the Space closed before hello")
        })
        .await
        .context("hello timed out")??;
        Ok(socket)
    }
}

fn is_transient(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    [
        "502",
        "503",
        "504",
        "bad gateway",
        "service unavailable",
        "connection",
        "timed out",
        "timeout",
        "closed",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

/// Runs one CLI command with isolated credentials and no interactive input.
pub fn cli(
    binary: &Path,
    credential: &Path,
    password: &str,
    args: &[&str],
    extra: &[(String, String)],
) -> Result<Output> {
    let mut command = Command::new(binary);
    isolate_env(&mut command);
    command
        .args(args)
        .env("NEHA_CREDENTIAL", credential)
        .env("NEHA_PASSWORD", password)
        .env("NEHA_LOG", "off")
        .env_remove("NEHA_TARGET");
    for (name, value) in extra {
        command.env(name, value);
    }
    command
        .stdin(Stdio::null())
        .output()
        .context("run neha CLI")
}

/// Requires a successful CLI result and returns stdout.
pub fn cli_stdout(output: &Output) -> Result<String> {
    if !output.status.success() {
        bail!(
            "CLI failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Writes the Cluster S3 configuration required by startup validation.
pub fn write_cluster_config(home: &Path, endpoint: &str) -> Result<()> {
    std::fs::create_dir_all(home.join("secrets"))?;
    let mut file = File::create(home.join("config.toml"))?;
    writeln!(
        file,
        "[storage]\nbackend = \"s3\"\nbucket = \"chaos\"\nregion = \"us-east-1\"\nendpoint = \"{endpoint}\"\nprefix = \"spaces\""
    )?;
    Ok(())
}

/// Reads the selected multi-Space credential saved by the real CLI.
pub fn selected_credential(credential: &Path) -> Result<Value> {
    let host: serde_json::Value = serde_json::from_slice(&std::fs::read(credential)?)?;
    let selected = host["space_id"].as_str().context("saved Space id")?;
    let mut space = host["spaces"]
        .as_array()
        .context("saved Spaces")?
        .iter()
        .find(|space| space["id"].as_str() == Some(selected))
        .context("no selected Space credential")?
        .clone();
    space["token"] = host["token"].clone();
    space["account"] = host["account"].clone();
    space["space_id"] = host["space_id"].clone();
    if let Some(local) = space["local_user_id"].as_str() {
        space["account"]["id"] = serde_json::json!(local);
    }
    Ok(space)
}

/// Returns a `PathBuf` for a per-process log.
pub fn process_log(root: &Path, role: &str, index: usize) -> PathBuf {
    root.join(format!("{role}-{index}.log"))
}

/// Returns a bounded tail of each process log for a failed Cluster fixture.
pub fn evidence_tail(root: &Path) -> String {
    let mut evidence = String::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return evidence;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("log") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let lines: Vec<_> = text.lines().collect();
        let start = lines.len().saturating_sub(20);
        evidence.push_str(&format!(
            "\n{}:\n{}\n",
            path.display(),
            lines[start..].join("\n")
        ));
    }
    evidence
}
