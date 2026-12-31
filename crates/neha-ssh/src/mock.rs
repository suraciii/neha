//! An in-process SSH server for SSH Computer tests.
//!
//! The server binds loopback, generates a random Ed25519 host key and client
//! key, runs exec requests through the local `sh`, and serves an SFTP
//! subsystem rooted at a temporary directory. It exists only for tests and for
//! the `test-support` feature another crate's integration tests enable.

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support {
    use std::collections::HashMap;
    use std::io::SeekFrom;
    use std::net::SocketAddr;
    use std::path::{Component, Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
    use russh::server::{
        self, Auth, ChannelOpenHandle, Msg, Server as _, Session, VerifiedPublicKey,
    };
    use russh::{Channel, ChannelId, ChannelMsg, ChannelOpenFailure, Disconnect, Sig};
    use russh_sftp::protocol::{
        Attrs, Data, File as SftpFile, FileAttributes, FileMode, Handle, Name, OpenFlags, Packet,
        Status, StatusCode, Version,
    };
    use russh_sftp::server::Handler as SftpHandler;
    use russh_sftp::server::StatusReply;
    use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::sync::{Mutex, Notify, watch};

    /// Returns a fresh Ed25519 private key in OpenSSH PEM form.
    ///
    /// A Space test stores it in a Vault entry when it needs a credential
    /// that the SSH key validator accepts and never signs in with.
    pub fn private_key_pem() -> String {
        PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
            .expect("a test client key")
            .to_openssh(russh::keys::ssh_key::LineEnding::LF)
            .expect("an OpenSSH private key")
            .to_string()
    }

    /// A one-way gate that holds one server step until a test opens it.
    ///
    /// Waiting costs nothing and no timer is involved: a test learns that the
    /// server reached the step through [`Self::wait_entered`], and lets every
    /// later visit through with [`Self::release`].
    pub struct StallGate {
        entered: Notify,
        open: watch::Sender<bool>,
    }

    impl StallGate {
        /// A gate that is closed until released.
        pub fn new() -> Arc<Self> {
            let (open, _) = watch::channel(false);
            Arc::new(Self {
                entered: Notify::new(),
                open,
            })
        }

        /// Waits until a session actually reached the held step.
        pub async fn wait_entered(&self) {
            self.entered.notified().await;
        }

        /// Opens the gate for the held step and every later one.
        pub fn release(&self) {
            let _ = self.open.send_replace(true);
        }

        /// Holds the current step until the gate is released.
        async fn hold(&self) {
            self.entered.notify_one();
            let mut open = self.open.subscribe();
            if *open.borrow() {
                return;
            }
            while open.changed().await.is_ok() {
                if *open.borrow() {
                    return;
                }
            }
        }
    }

    /// Hooks that let a test steer what the mock server does.
    #[derive(Clone, Default)]
    pub struct MockHooks {
        /// Answers a command with canned output instead of running it through
        /// the local `sh`; a command the hook refuses falls back to the shell.
        pub exec_hook: Option<ExecHook>,
        /// Holds password authentication until the gate is released.
        pub auth_gate: Option<Arc<StallGate>>,
        /// Holds the `none` authentication a probe's first step sends.
        pub auth_none_gate: Option<Arc<StallGate>>,
        /// Holds the reply to a session channel open until the gate is released.
        pub channel_open_gate: Option<Arc<StallGate>>,
        /// Refuses every session channel open with this reason.
        pub refuse_channel_open: Option<ChannelRefusal>,
        /// Closes the command's channel as soon as `TERM` arrives, like a host
        /// whose process exits on `TERM` and reports its channel closed.
        pub exit_on_term: bool,
        /// Reports `ExitStatus(0)` on `TERM` without ever closing the channel
        /// (even on `KILL`), simulating a transport that blackholes after the
        /// process reported an exit.
        pub exit_without_close_on_term: bool,
        /// Drops the whole transport as soon as `TERM` arrives, so a timeout
        /// cleanup cannot receive a clean channel close.
        pub disconnect_on_term: bool,
        /// The `error_message` every SFTP status error carries.
        pub sftp_error_message: Option<String>,
        /// Answers this many SFTP write requests normally, then reports the
        /// connection lost on every later write.
        pub sftp_write_loss_after: Option<usize>,
        /// Answers this many SFTP requests normally, then reports the
        /// connection lost on every later one.
        pub sftp_request_loss_after: Option<usize>,
        /// Answers this many SFTP requests normally, then holds every later
        /// one until `sftp_request_gate` is released.
        pub sftp_request_gate_after: Option<usize>,
        /// The gate `sftp_request_gate_after` holds requests on.
        pub sftp_request_gate: Option<Arc<StallGate>>,
        /// The size the SFTP `stat` request reports instead of the file's own,
        /// so a test can pretend a host under-reported a growing file.
        pub sftp_reported_size: Option<u64>,
        /// Fails the SFTP `realpath` request a probe needs for its default
        /// directory.
        pub fail_sftp_realpath: bool,
        /// Rejects `posix-rename@openssh.com` with `OpUnsupported` so tests
        /// can verify the SFTP v3 in-place edit fallback.
        pub disable_posix_rename: bool,
        /// Refuses exclusive temp-file creation (`CREATE | EXCLUDE`) with
        /// `PermissionDenied` so tests can verify the in-place edit fallback.
        pub deny_sftp_temp_create: bool,
        /// Holds exclusive temp-file creation (`CREATE | EXCLUDE`) until the
        /// gate is released so TOCTOU edit tests can mutate or delete the
        /// target file after the read phase completes.
        pub sftp_temp_create_gate: Option<Arc<StallGate>>,
    }

    /// A canned answer the mock server gives in place of running a command.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ExecAnswer {
        /// Text written to the command's standard output.
        pub stdout: String,
        /// Text written to the command's standard error.
        pub stderr: String,
        /// The exit status the command reports.
        pub exit_code: u32,
    }

    impl ExecAnswer {
        /// An answer that exited successfully with the given output.
        pub fn ok(stdout: impl Into<String>) -> Self {
            Self {
                stdout: stdout.into(),
                stderr: String::new(),
                exit_code: 0,
            }
        }

        /// An answer that failed with the given code and standard error.
        pub fn failed(exit_code: u32, stderr: impl Into<String>) -> Self {
            Self {
                stdout: String::new(),
                stderr: stderr.into(),
                exit_code,
            }
        }
    }

    /// Returns a canned answer for one command string, or `None` to let the
    /// command run through the local shell as usual.
    pub type ExecHook = Arc<dyn Fn(&str) -> Option<ExecAnswer> + Send + Sync>;

    /// One session channel open the mock server refuses.
    #[derive(Clone)]
    pub struct ChannelRefusal {
        /// The numeric SSH failure code the client maps to a fixed sentence.
        pub code: u32,
        /// Text the server sends; the client must never repeat it.
        pub reason: String,
    }

    /// Kills one mock command's process group after a channel close or a
    /// terminal signal, so the shell's children do not outlive the test.
    #[cfg(unix)]
    fn kill_command_group(pid: Option<u32>) {
        let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) else {
            return;
        };
        let Some(pid) = rustix::process::Pid::from_raw(pid) else {
            return;
        };
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }

    #[cfg(not(unix))]
    fn kill_command_group(_pid: Option<u32>) {}

    /// One running mock command's cancellation state.
    ///
    /// The registry key is a server-wide command id, not a `ChannelId`:
    /// channel ids are only unique within one connection. The state is
    /// registered before the shell task starts, so a cancel that races the
    /// spawn is observed when the shell records its process-group id.
    #[derive(Default)]
    struct CommandState {
        inner: std::sync::Mutex<CommandStateInner>,
    }

    #[derive(Default)]
    struct CommandStateInner {
        pid: Option<u32>,
        cancelled: bool,
    }

    impl CommandState {
        /// Records the spawned shell's pid; returns whether it was already cancelled.
        fn record_pid(&self, pid: Option<u32>) -> bool {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.pid = pid;
            inner.cancelled
        }

        /// Marks the command cancelled and kills its process group if known.
        fn cancel(&self) {
            let pid = {
                let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
                inner.cancelled = true;
                inner.pid
            };
            kill_command_group(pid);
        }
    }

    /// Running mock commands keyed by server-wide command id.
    ///
    /// `closing` shares one lock with registration: once the server drops, a
    /// racing `exec_request` either registered first and is drained, or sees
    /// `closing` and is refused.
    #[derive(Default)]
    struct CommandRegistry {
        inner: std::sync::Mutex<CommandRegistryInner>,
    }

    #[derive(Default)]
    struct CommandRegistryInner {
        closing: bool,
        next_command_id: u64,
        commands: HashMap<u64, Arc<CommandState>>,
    }

    impl CommandRegistry {
        /// Allocates a server-wide command id and registers one command unless
        /// the server is already closing.
        fn register(&self, state: Arc<CommandState>) -> Option<u64> {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.closing {
                return None;
            }
            inner.next_command_id += 1;
            let id = inner.next_command_id;
            inner.commands.insert(id, state);
            Some(id)
        }

        /// Removes one finished or cancelled command.
        fn remove(&self, id: u64) -> Option<Arc<CommandState>> {
            self.inner
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .commands
                .remove(&id)
        }

        /// Cancels one command after a terminal signal.
        fn cancel(&self, id: u64) {
            if let Some(state) = self.remove(id) {
                state.cancel();
            }
        }

        /// Refuses new registrations and cancels every running command.
        fn close_all(&self) {
            let states: Vec<Arc<CommandState>> = {
                let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
                inner.closing = true;
                inner.commands.drain().map(|(_, state)| state).collect()
            };
            for state in states {
                state.cancel();
            }
        }
    }

    /// An SSH server that accepts one generated key and one password.
    pub struct MockSshServer {
        address: SocketAddr,
        fingerprint: String,
        key_pem: String,
        password: String,
        root: PathBuf,
        join: tokio::task::JoinHandle<()>,
        connections: Arc<AtomicU64>,
        authentications: Arc<AtomicU64>,
        passwords: Arc<std::sync::Mutex<Vec<String>>>,
        signals: Arc<std::sync::Mutex<Vec<(String, std::time::Instant)>>>,
        executed: Arc<std::sync::Mutex<Vec<String>>>,
        commands: Arc<CommandRegistry>,
        _root: tempfile::TempDir,
    }

    impl MockSshServer {
        /// Starts a server on a loopback port.
        pub async fn start() -> Self {
            Self::start_with(MockHooks::default()).await
        }

        /// Starts a server that follows the given test hooks.
        pub async fn start_with(hooks: MockHooks) -> Self {
            let host_key =
                PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("a host key");
            let fingerprint = host_key
                .public_key()
                .fingerprint(HashAlg::Sha256)
                .to_string();
            let client_key =
                PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("a client key");
            let key_pem = client_key
                .to_openssh(russh::keys::ssh_key::LineEnding::LF)
                .expect("an OpenSSH private key")
                .to_string();
            let authorized = client_key.public_key().clone();
            let password = "neha-test-password".to_owned();
            let root = tempfile::tempdir().expect("a mock root");
            let root_path = root.path().to_path_buf();
            let connections = Arc::new(AtomicU64::new(0));
            let authentications = Arc::new(AtomicU64::new(0));
            let passwords = Arc::new(std::sync::Mutex::new(Vec::new()));
            let signals = Arc::new(std::sync::Mutex::new(Vec::new()));
            let executed = Arc::new(std::sync::Mutex::new(Vec::new()));
            let commands: Arc<CommandRegistry> = Arc::new(CommandRegistry::default());
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let server_root = root_path.clone();
            let server_connections = Arc::clone(&connections);
            let server_authentications = Arc::clone(&authentications);
            let server_passwords = Arc::clone(&passwords);
            let server_signals = Arc::clone(&signals);
            let server_executed = Arc::clone(&executed);
            let server_commands = Arc::clone(&commands);
            let server_password = password.clone();
            let join = tokio::spawn(async move {
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .expect("a loopback listener");
                let address = listener.local_addr().expect("a bound address");
                let mut config = server::Config::default();
                config.keys = vec![host_key];
                config.auth_rejection_time = Duration::from_millis(1);
                config.auth_rejection_time_initial = Some(Duration::ZERO);
                let mut server = MockServer {
                    authorized,
                    password: server_password,
                    root: server_root,
                    connections: server_connections,
                    authentications: server_authentications,
                    passwords: server_passwords,
                    signals: server_signals,
                    executed: server_executed,
                    commands: server_commands,
                    hooks,
                };
                let running = server.run_on_socket(Arc::new(config), &listener);
                ready_tx.send(address).expect("a listening test");
                let _ = running.await;
            });
            let address = ready_rx.await.expect("a started mock SSH server");

            Self {
                address,
                fingerprint,
                key_pem,
                password,
                root: root_path,
                _root: root,
                join,
                connections,
                authentications,
                passwords,
                signals,
                executed,
                commands,
            }
        }

        /// The bound loopback address.
        pub fn address(&self) -> SocketAddr {
            self.address
        }

        /// The bound loopback port.
        pub fn port(&self) -> u16 {
            self.address.port()
        }

        /// The host key's OpenSSH `SHA256:<base64>` fingerprint.
        pub fn fingerprint(&self) -> &str {
            &self.fingerprint
        }

        /// The client private key in OpenSSH PEM form that the server accepts.
        pub fn key_pem(&self) -> &str {
            &self.key_pem
        }

        /// The password the server accepts.
        pub fn password(&self) -> &str {
            &self.password
        }

        /// The temporary directory the SFTP subsystem serves as its root.
        pub fn root(&self) -> &Path {
            &self.root
        }

        /// How many transport connections the server has accepted.
        pub fn connections(&self) -> u64 {
            self.connections.load(Ordering::SeqCst)
        }

        /// How many password authentication attempts the server has seen.
        pub fn authentications(&self) -> u64 {
            self.authentications.load(Ordering::SeqCst)
        }

        /// Every password value the server has received, in arrival order.
        ///
        /// A test proves one host never received a credential that belongs to
        /// another by reading the values, not only counting them.
        pub fn passwords(&self) -> Vec<String> {
            self.passwords
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
        }

        /// The signals the server received, in arrival order.
        pub async fn signals(&self) -> Vec<String> {
            self.signal_times()
                .await
                .into_iter()
                .map(|(name, _)| name)
                .collect()
        }

        /// Every exec command string the server ran, in arrival order.
        pub fn commands(&self) -> Vec<String> {
            self.executed
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
        }

        /// The signals and the instant each arrived.
        pub async fn signal_times(&self) -> Vec<(String, std::time::Instant)> {
            self.signals
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
        }
    }

    impl Drop for MockSshServer {
        fn drop(&mut self) {
            self.commands.close_all();
            self.join.abort();
        }
    }

    #[derive(Clone)]
    struct MockServer {
        authorized: PublicKey,
        password: String,
        root: PathBuf,
        connections: Arc<AtomicU64>,
        authentications: Arc<AtomicU64>,
        passwords: Arc<std::sync::Mutex<Vec<String>>>,
        signals: Arc<std::sync::Mutex<Vec<(String, std::time::Instant)>>>,
        executed: Arc<std::sync::Mutex<Vec<String>>>,
        commands: Arc<CommandRegistry>,
        hooks: MockHooks,
    }

    impl server::Server for MockServer {
        type Handler = MockSession;

        fn new_client(&mut self, _: Option<SocketAddr>) -> MockSession {
            self.connections.fetch_add(1, Ordering::SeqCst);
            MockSession {
                authorized: self.authorized.clone(),
                password: self.password.clone(),
                root: self.root.clone(),
                channels: Arc::new(Mutex::new(HashMap::new())),
                authentications: Arc::clone(&self.authentications),
                passwords: Arc::clone(&self.passwords),
                signals: Arc::clone(&self.signals),
                executed: Arc::clone(&self.executed),
                commands: Arc::clone(&self.commands),
                command_ids: HashMap::new(),
                hooks: self.hooks.clone(),
            }
        }
    }

    struct MockSession {
        authorized: PublicKey,
        password: String,
        root: PathBuf,
        channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
        authentications: Arc<AtomicU64>,
        /// Every password this server received, for tests that prove which
        /// credential reached which host.
        passwords: Arc<std::sync::Mutex<Vec<String>>>,
        signals: Arc<std::sync::Mutex<Vec<(String, std::time::Instant)>>>,
        executed: Arc<std::sync::Mutex<Vec<String>>>,
        commands: Arc<CommandRegistry>,
        command_ids: HashMap<ChannelId, u64>,
        hooks: MockHooks,
    }

    impl Drop for MockSession {
        fn drop(&mut self) {
            // Records when the server observed the transport ending, so a test
            // can assert that channel signals (TERM/KILL) arrived before the
            // client disconnected the connection.
            if let Ok(mut signals) = self.signals.lock() {
                signals.push(("DISCONNECT".to_owned(), std::time::Instant::now()));
            }
        }
    }

    impl server::Handler for MockSession {
        type Error = russh::Error;

        async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
            if let Some(gate) = self.hooks.auth_none_gate.clone() {
                gate.hold().await;
            }
            Ok(Auth::reject())
        }

        async fn auth_password(
            &mut self,
            _user: &str,
            password: &str,
        ) -> Result<Auth, Self::Error> {
            self.authentications.fetch_add(1, Ordering::SeqCst);
            self.passwords
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(password.to_owned());
            if let Some(gate) = self.hooks.auth_gate.clone() {
                gate.hold().await;
            }
            Ok(if password == self.password {
                Auth::Accept
            } else {
                Auth::reject()
            })
        }

        async fn auth_publickey(
            &mut self,
            _user: &str,
            key: VerifiedPublicKey<'_>,
        ) -> Result<Auth, Self::Error> {
            Ok(if key.public_key == &self.authorized {
                Auth::Accept
            } else {
                Auth::reject()
            })
        }

        async fn channel_close(
            &mut self,
            channel: ChannelId,
            _session: &mut Session,
        ) -> Result<(), Self::Error> {
            self.channels.lock().await.remove(&channel);
            self.command_ids.remove(&channel);
            Ok(())
        }

        async fn channel_open_session(
            &mut self,
            channel: Channel<Msg>,
            reply: ChannelOpenHandle,
            _session: &mut Session,
        ) -> Result<(), Self::Error> {
            if let Some(gate) = self.hooks.channel_open_gate.clone() {
                gate.hold().await;
            }
            if let Some(refusal) = &self.hooks.refuse_channel_open {
                reply
                    .reject(ChannelOpenFailure::Other {
                        code: refusal.code,
                        reason: refusal.reason.clone(),
                    })
                    .await;
                return Ok(());
            }
            self.channels.lock().await.insert(channel.id(), channel);
            reply.accept().await;
            Ok(())
        }

        async fn exec_request(
            &mut self,
            channel_id: ChannelId,
            data: &[u8],
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            let command = String::from_utf8_lossy(data).into_owned();
            self.executed
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(command.clone());
            let channel = self.channels.lock().await.remove(&channel_id);
            let Some(channel) = channel else {
                session.channel_failure(channel_id)?;
                return Ok(());
            };
            if command.trim() == "!disconnect" {
                session.channel_success(channel_id)?;
                session.disconnect(Disconnect::ByApplication, "", "")?;
                return Ok(());
            }
            if let Some(answer) = self
                .hooks
                .exec_hook
                .as_ref()
                .and_then(|hook| hook(&command))
            {
                session.channel_success(channel_id)?;
                tokio::spawn(async move {
                    if !answer.stdout.is_empty() {
                        let _ = channel.data_bytes(answer.stdout.into_bytes()).await;
                    }
                    if !answer.stderr.is_empty() {
                        let _ = channel
                            .extended_data_bytes(1, answer.stderr.into_bytes())
                            .await;
                    }
                    let _ = channel.exit_status(answer.exit_code).await;
                    let _ = channel.close().await;
                });
                return Ok(());
            }
            let state = Arc::new(CommandState::default());
            let Some(command_id) = self.commands.register(Arc::clone(&state)) else {
                session.channel_failure(channel_id)?;
                return Ok(());
            };
            self.command_ids.insert(channel_id, command_id);
            session.channel_success(channel_id)?;
            let root = self.root.clone();
            let commands = Arc::clone(&self.commands);
            tokio::spawn(async move {
                run_command(channel, command, root, command_id, commands, state).await;
            });
            Ok(())
        }

        async fn subsystem_request(
            &mut self,
            channel_id: ChannelId,
            name: &str,
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            if name != "sftp" {
                session.channel_failure(channel_id)?;
                return Ok(());
            }
            let channel = self.channels.lock().await.remove(&channel_id);
            let Some(channel) = channel else {
                session.channel_failure(channel_id)?;
                return Ok(());
            };
            session.channel_success(channel_id)?;
            let root = self.root.clone();
            let error_message = self.hooks.sftp_error_message.clone();
            let fail_realpath = self.hooks.fail_sftp_realpath;
            let write_loss_after = self.hooks.sftp_write_loss_after;
            let request_loss_after = self.hooks.sftp_request_loss_after;
            let request_gate_after = self.hooks.sftp_request_gate_after;
            let request_gate = self.hooks.sftp_request_gate.clone();
            let reported_size = self.hooks.sftp_reported_size;
            let disable_posix_rename = self.hooks.disable_posix_rename;
            let deny_temp_create = self.hooks.deny_sftp_temp_create;
            let temp_create_gate = self.hooks.sftp_temp_create_gate.clone();
            tokio::spawn(async move {
                russh_sftp::server::run(
                    channel.into_stream(),
                    MockSftp {
                        root,
                        directories: HashMap::new(),
                        error_message,
                        fail_realpath,
                        write_loss_after,
                        request_loss_after,
                        request_gate_after,
                        request_gate,
                        reported_size,
                        disable_posix_rename,
                        deny_temp_create,
                        temp_create_gate,
                        writes: 0,
                        requests: 0,
                    },
                )
                .await;
            });
            Ok(())
        }

        async fn signal(
            &mut self,
            channel: ChannelId,
            signal: Sig,
            session: &mut Session,
        ) -> Result<(), Self::Error> {
            if let Ok(mut signals) = self.signals.lock() {
                signals.push((format!("{signal:?}"), std::time::Instant::now()));
            }
            if matches!(signal, Sig::TERM) && self.hooks.disconnect_on_term {
                session.disconnect(Disconnect::ByApplication, "", "")?;
                return Ok(());
            }
            if matches!(signal, Sig::TERM) && self.hooks.exit_without_close_on_term {
                session.exit_status_request(channel, 0)?;
                return Ok(());
            }
            if matches!(signal, Sig::TERM) && self.hooks.exit_on_term {
                if let Some(command_id) = self.command_ids.remove(&channel) {
                    self.commands.cancel(command_id);
                }
                session.close(channel)?;
                return Ok(());
            }
            // A real host may close on TERM; keeping the channel alive proves
            // the client still escalates to KILL after the grace period.
            if matches!(signal, Sig::KILL) {
                if self.hooks.exit_without_close_on_term {
                    return Ok(());
                }
                if let Some(command_id) = self.command_ids.remove(&channel) {
                    self.commands.cancel(command_id);
                }
                session.close(channel)?;
            }
            Ok(())
        }
    }

    /// Runs one exec command through the local shell and pipes it to a channel.
    async fn run_command(
        channel: Channel<Msg>,
        command: String,
        root: PathBuf,
        command_id: u64,
        commands: Arc<CommandRegistry>,
        state: Arc<CommandState>,
    ) {
        struct CommandSlot {
            commands: Arc<CommandRegistry>,
            command_id: u64,
        }
        impl Drop for CommandSlot {
            fn drop(&mut self) {
                self.commands.remove(self.command_id);
            }
        }
        let _slot = CommandSlot {
            commands: Arc::clone(&commands),
            command_id,
        };
        let mut shell = tokio::process::Command::new("sh");
        shell
            .arg("-c")
            .arg(&command)
            .current_dir(&root)
            // The remote login's home is the mock root, so a command that
            // reads `$HOME` or writes `~/.config` stays inside the test's
            // temporary directory instead of this machine user's home.
            .env("HOME", &root)
            .env("XDG_CONFIG_HOME", root.join(".config"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        shell.process_group(0);
        let mut child = match shell.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = channel
                    .extended_data_bytes(1, format!("cannot start a shell: {error}"))
                    .await;
                let _ = channel.exit_status(127).await;
                let _ = channel.close().await;
                return;
            }
        };
        let pid = child.id();
        if state.record_pid(pid) {
            kill_command_group(pid);
            let _ = child.kill().await;
            let _ = child.wait().await;
            return;
        }
        let (mut read, write) = channel.split();
        let write = Arc::new(write);
        let stdin = child.stdin.take();
        let input = tokio::spawn(async move {
            let Some(mut stdin) = stdin else {
                return false;
            };
            let mut closed = false;
            loop {
                match read.wait().await {
                    Some(ChannelMsg::Data { data }) => {
                        if stdin.write_all(&data).await.is_err() {
                            break;
                        }
                    }
                    Some(ChannelMsg::Eof) => break,
                    Some(ChannelMsg::Close) => {
                        closed = true;
                        break;
                    }
                    Some(_) => {}
                    None => {
                        // The peer closed the channel; like a real host, the
                        // shell is killed instead of being left to outlive
                        // the connection.
                        closed = true;
                        break;
                    }
                }
            }
            let _ = stdin.shutdown().await;
            closed
        });
        let stdout = tokio::spawn(pump(child.stdout.take(), Arc::clone(&write), None));
        let stderr = tokio::spawn(pump(child.stderr.take(), Arc::clone(&write), Some(1)));
        let status = tokio::select! {
            status = child.wait() => status,
            closed = input => {
                if closed.unwrap_or(false) {
                    #[cfg(unix)]
                    kill_command_group(child.id());
                    let _ = child.kill().await;
                }
                child.wait().await
            }
        };
        let _ = stdout.await;
        let _ = stderr.await;
        let code = status
            .ok()
            .and_then(|status| status.code())
            .and_then(|code| u32::try_from(code).ok())
            .unwrap_or(1);
        let _ = write.exit_status(code).await;
        let _ = write.close().await;
    }

    /// Copies one process stream to a channel stream.
    async fn pump(
        reader: Option<impl AsyncRead + Unpin>,
        write: Arc<russh::ChannelWriteHalf<Msg>>,
        extended: Option<u32>,
    ) {
        let Some(mut reader) = reader else {
            return;
        };
        let mut buffer = [0_u8; 8 * 1024];
        loop {
            let read = match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            let data = buffer[..read].to_vec();
            let written = match extended {
                Some(extended) => write.extended_data_bytes(extended, data).await,
                None => write.data_bytes(data).await,
            };
            if written.is_err() {
                break;
            }
        }
    }

    /// The SFTP subsystem: a plain filesystem rooted at the mock directory.
    struct MockSftp {
        root: PathBuf,
        directories: HashMap<String, Vec<SftpFile>>,
        /// Text every status error carries; tests prove the client never
        /// repeats it.
        error_message: Option<String>,
        /// Refuses the `realpath` request a probe's default directory needs.
        fail_realpath: bool,
        /// How many write requests this session answers before it reports the
        /// connection lost.
        write_loss_after: Option<usize>,
        /// The size `stat` reports instead of the file's own, when set.
        reported_size: Option<u64>,
        /// Rejects `posix-rename@openssh.com` with `OpUnsupported`.
        disable_posix_rename: bool,
        /// Rejects `CREATE | EXCLUDE` opens with `PermissionDenied`.
        deny_temp_create: bool,
        /// Holds `CREATE | EXCLUDE` opens until released.
        temp_create_gate: Option<Arc<StallGate>>,
        /// How many write requests this session has answered.
        writes: usize,
        /// How many SFTP requests this session has answered.
        requests: usize,
        /// How many requests this session answers before it reports the
        /// connection lost.
        request_loss_after: Option<usize>,
        /// How many requests this session answers before it holds later ones.
        request_gate_after: Option<usize>,
        /// The gate later requests wait on.
        request_gate: Option<Arc<StallGate>>,
    }

    impl SftpHandler for MockSftp {
        type Error = StatusReply;

        fn unimplemented(&self) -> Self::Error {
            self.status(StatusCode::OpUnsupported)
        }

        async fn init(
            &mut self,
            _version: u32,
            _extensions: HashMap<String, String>,
        ) -> Result<Version, Self::Error> {
            let mut version = Version::new();
            if !self.disable_posix_rename {
                version.extensions.insert(
                    russh_sftp::extensions::POSIX_RENAME.to_owned(),
                    "1".to_owned(),
                );
            }
            Ok(version)
        }

        async fn open(
            &mut self,
            id: u32,
            filename: String,
            pflags: OpenFlags,
            attrs: FileAttributes,
        ) -> Result<Handle, Self::Error> {
            self.request().await?;
            if pflags.contains(OpenFlags::CREATE | OpenFlags::EXCLUDE) {
                if let Some(gate) = self.temp_create_gate.clone() {
                    gate.hold().await;
                }
                if self.deny_temp_create {
                    return Err(self.status(StatusCode::PermissionDenied));
                }
            }
            let path = self.host_path(&filename)?;
            std::fs::OpenOptions::from(pflags)
                .open(&path)
                .map_err(|error| self.status(status_code(&error)))?;
            #[cfg(unix)]
            if pflags.contains(OpenFlags::CREATE)
                && let Some(perms) = attrs.permissions
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ =
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(perms & 0o777));
            }
            #[cfg(not(unix))]
            let _ = attrs;
            Ok(Handle {
                id,
                handle: filename.into(),
            })
        }

        async fn close(
            &mut self,
            id: u32,
            handle: russh_sftp::protocol::SftpHandle,
        ) -> Result<Status, Self::Error> {
            self.directories.remove(&handle_string(&handle));
            Ok(ok(id))
        }

        async fn read(
            &mut self,
            id: u32,
            handle: russh_sftp::protocol::SftpHandle,
            offset: u64,
            len: u32,
        ) -> Result<Data, Self::Error> {
            self.request().await?;
            let path = self.host_path(&handle_string(&handle))?;
            let mut file =
                std::fs::File::open(&path).map_err(|error| self.status(status_code(&error)))?;
            let mut buffer = vec![0_u8; len as usize];
            use std::io::{Read as _, Seek as _};
            file.seek(SeekFrom::Start(offset))
                .map_err(|error| self.status(status_code(&error)))?;
            let read = file
                .read(&mut buffer)
                .map_err(|error| self.status(status_code(&error)))?;
            if read == 0 {
                return Err(self.status(StatusCode::Eof));
            }
            buffer.truncate(read);
            Ok(Data { id, data: buffer })
        }

        async fn write(
            &mut self,
            id: u32,
            handle: russh_sftp::protocol::SftpHandle,
            offset: u64,
            data: Vec<u8>,
        ) -> Result<Status, Self::Error> {
            self.request().await?;
            self.writes += 1;
            if self
                .write_loss_after
                .is_some_and(|limit| self.writes > limit)
            {
                return Err(self.status(StatusCode::ConnectionLost));
            }
            let path = self.host_path(&handle_string(&handle))?;
            use std::io::{Seek as _, Write as _};
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(|error| self.status(status_code(&error)))?;
            file.seek(SeekFrom::Start(offset))
                .map_err(|error| self.status(status_code(&error)))?;
            file.write_all(&data)
                .map_err(|error| self.status(status_code(&error)))?;
            Ok(ok(id))
        }

        async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
            self.request().await?;
            let path = self.host_path(&path)?;
            let metadata = std::fs::symlink_metadata(&path)
                .map_err(|error| self.status(status_code(&error)))?;
            Ok(Attrs {
                id,
                attrs: file_attributes(&metadata),
            })
        }

        async fn fstat(
            &mut self,
            id: u32,
            handle: russh_sftp::protocol::SftpHandle,
        ) -> Result<Attrs, Self::Error> {
            self.request().await?;
            let path = self.host_path(&handle_string(&handle))?;
            let metadata =
                std::fs::metadata(&path).map_err(|error| self.status(status_code(&error)))?;
            Ok(Attrs {
                id,
                attrs: file_attributes(&metadata),
            })
        }

        async fn setstat(
            &mut self,
            id: u32,
            _path: String,
            _attrs: FileAttributes,
        ) -> Result<Status, Self::Error> {
            Ok(ok(id))
        }

        async fn fsetstat(
            &mut self,
            id: u32,
            handle: russh_sftp::protocol::SftpHandle,
            attrs: FileAttributes,
        ) -> Result<Status, Self::Error> {
            #[cfg(unix)]
            if let Some(perms) = attrs.permissions {
                use std::os::unix::fs::PermissionsExt as _;
                let path = self.host_path(&handle_string(&handle))?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(perms & 0o777))
                    .map_err(|error| self.status(status_code(&error)))?;
            }
            #[cfg(not(unix))]
            let _ = (handle, attrs);
            Ok(ok(id))
        }

        async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
            self.request().await?;
            let host = self.host_path(&path)?;
            let mut files = Vec::new();
            for entry in
                std::fs::read_dir(&host).map_err(|error| self.status(status_code(&error)))?
            {
                let Ok(entry) = entry else { continue };
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                files.push(SftpFile::new(
                    entry.file_name().to_string_lossy().into_owned(),
                    file_attributes(&metadata),
                ));
            }
            self.directories.insert(path.clone(), files);
            Ok(Handle {
                id,
                handle: path.into(),
            })
        }

        async fn readdir(
            &mut self,
            id: u32,
            handle: russh_sftp::protocol::SftpHandle,
        ) -> Result<Name, Self::Error> {
            self.request().await?;
            let path = handle_string(&handle);
            match self.directories.remove(&path) {
                Some(files) if !files.is_empty() => Ok(Name { id, files }),
                _ => Err(self.status(StatusCode::Eof)),
            }
        }

        async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
            let path = self.host_path(&filename)?;
            std::fs::remove_file(&path).map_err(|error| self.status(status_code(&error)))?;
            Ok(ok(id))
        }

        async fn mkdir(
            &mut self,
            id: u32,
            path: String,
            _attrs: FileAttributes,
        ) -> Result<Status, Self::Error> {
            let path = self.host_path(&path)?;
            std::fs::create_dir(&path).map_err(|error| self.status(status_code(&error)))?;
            Ok(ok(id))
        }

        async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
            let path = self.host_path(&path)?;
            std::fs::remove_dir(&path).map_err(|error| self.status(status_code(&error)))?;
            Ok(ok(id))
        }

        async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
            if self.fail_realpath {
                return Err(self.status(StatusCode::PermissionDenied));
            }
            let host = self.host_path(&path)?;
            let canonical =
                std::fs::canonicalize(&host).map_err(|error| self.status(status_code(&error)))?;
            Ok(Name {
                id,
                files: vec![SftpFile::dummy(canonical.to_string_lossy().into_owned())],
            })
        }

        async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
            self.request().await?;
            let path = self.host_path(&path)?;
            let metadata =
                std::fs::metadata(&path).map_err(|error| self.status(status_code(&error)))?;
            let mut attributes = file_attributes(&metadata);
            if let Some(size) = self.reported_size {
                attributes.size = Some(size);
            }
            Ok(Attrs {
                id,
                attrs: attributes,
            })
        }

        async fn rename(
            &mut self,
            id: u32,
            oldpath: String,
            newpath: String,
        ) -> Result<Status, Self::Error> {
            self.request().await?;
            let oldpath = self.host_path(&oldpath)?;
            let newpath = self.host_path(&newpath)?;
            // Plain SFTP v3 `rename` must reject an existing destination path.
            if std::fs::symlink_metadata(&newpath).is_ok() {
                return Err(self.status(StatusCode::Failure));
            }
            std::fs::rename(&oldpath, &newpath)
                .map_err(|error| self.status(status_code(&error)))?;
            Ok(ok(id))
        }

        async fn readlink(&mut self, _id: u32, _path: String) -> Result<Name, Self::Error> {
            Err(self.status(StatusCode::OpUnsupported))
        }

        async fn symlink(
            &mut self,
            _id: u32,
            _linkpath: String,
            _targetpath: String,
        ) -> Result<Status, Self::Error> {
            Err(self.status(StatusCode::OpUnsupported))
        }

        async fn extended(
            &mut self,
            id: u32,
            request: String,
            data: Vec<u8>,
        ) -> Result<Packet, Self::Error> {
            self.request().await?;
            if request == russh_sftp::extensions::POSIX_RENAME && !self.disable_posix_rename {
                let Some((oldpath, newpath)) = decode_sftp_string_pair(&data) else {
                    return Err(self.status(StatusCode::BadMessage));
                };
                let oldpath = self.host_path(&oldpath)?;
                let newpath = self.host_path(&newpath)?;
                std::fs::rename(&oldpath, &newpath)
                    .map_err(|error| self.status(status_code(&error)))?;
                return Ok(Packet::Status(ok(id)));
            }
            Err(self.status(StatusCode::OpUnsupported))
        }
    }

    impl MockSftp {
        /// Counts one request and applies the request loss and gate hooks.
        async fn request(&mut self) -> Result<(), StatusReply> {
            self.requests += 1;
            if let Some(limit) = self.request_loss_after
                && self.requests > limit
            {
                return Err(self.status(StatusCode::ConnectionLost));
            }
            if let Some(limit) = self.request_gate_after
                && self.requests > limit
                && let Some(gate) = self.request_gate.clone()
            {
                gate.hold().await;
            }

            Ok(())
        }

        /// Builds the status error every failing request answers with.
        fn status(&self, code: StatusCode) -> StatusReply {
            match &self.error_message {
                Some(message) => StatusReply::new(code).with_message(message.clone()),
                None => StatusReply::new(code),
            }
        }

        /// Maps one client path into the mock root, refusing an escape.
        fn host_path(&self, path: &str) -> Result<PathBuf, StatusReply> {
            let relative = if path.is_empty() || path == "." {
                PathBuf::new()
            } else if path.starts_with('/') {
                let p = Path::new(path);
                if let Ok(relative) = p.strip_prefix(&self.root) {
                    relative.to_path_buf()
                } else if let Ok(canonical_root) = std::fs::canonicalize(&self.root)
                    && let Ok(relative) = p.strip_prefix(&canonical_root)
                {
                    relative.to_path_buf()
                } else {
                    return Err(self.status(StatusCode::PermissionDenied));
                }
            } else {
                PathBuf::from(path)
            };
            let mut resolved = self.root.clone();
            for component in relative.components() {
                match component {
                    Component::Normal(part) => resolved.push(part),
                    Component::CurDir => {}
                    _ => return Err(self.status(StatusCode::PermissionDenied)),
                }
            }

            Ok(resolved)
        }
    }

    /// Decodes two SFTP wire-encoded UTF-8 strings (`u32 BE len` + bytes) as
    /// carried by `posix-rename@openssh.com`.
    fn decode_sftp_string_pair(data: &[u8]) -> Option<(String, String)> {
        fn read_str(rest: &mut &[u8]) -> Option<String> {
            let len_bytes: [u8; 4] = rest.get(..4)?.try_into().ok()?;
            *rest = &rest[4..];
            let len = u32::from_be_bytes(len_bytes) as usize;
            let bytes = rest.get(..len)?;
            *rest = &rest[len..];
            std::str::from_utf8(bytes).ok().map(str::to_owned)
        }
        let mut rest = data;
        let first = read_str(&mut rest)?;
        let second = read_str(&mut rest)?;
        if !rest.is_empty() {
            return None;
        }
        Some((first, second))
    }

    /// Reads a handle, which this server keeps as the client path.
    fn handle_string(handle: &russh_sftp::protocol::SftpHandle) -> String {
        String::from_utf8_lossy(handle.as_bytes()).into_owned()
    }

    /// Builds a successful status.
    fn ok(id: u32) -> Status {
        Status {
            id,
            status_code: StatusCode::Ok,
            error_message: StatusCode::Ok.to_string(),
            language_tag: "en-US".to_owned(),
        }
    }

    /// Maps a filesystem error to the nearest SFTP status.
    fn status_code(error: &std::io::Error) -> StatusCode {
        match error.kind() {
            std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
            std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
            _ => StatusCode::Failure,
        }
    }

    /// Converts one filesystem metadata value into SFTP attributes.
    fn file_attributes(metadata: &std::fs::Metadata) -> FileAttributes {
        let mut attributes = FileAttributes {
            size: Some(metadata.len()),
            ..FileAttributes::default()
        };
        let mode = if metadata.is_dir() {
            FileMode::DIR
        } else if metadata.file_type().is_symlink() {
            FileMode::LNK
        } else if metadata.is_file() {
            FileMode::REG
        } else {
            FileMode::empty()
        };
        attributes.set_type(mode);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let permissions = metadata.permissions().mode();
            attributes.permissions = Some(attributes.permissions.unwrap_or_default() | permissions);
        }
        let seconds = |time: std::io::Result<std::time::SystemTime>| {
            time.ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs() as u32)
        };
        attributes.mtime = seconds(metadata.modified());
        attributes.atime = seconds(metadata.accessed());

        attributes
    }
}
