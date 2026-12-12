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
        /// Holds password authentication until the gate is released.
        pub auth_gate: Option<Arc<StallGate>>,
        /// Holds the `none` authentication a probe's first step sends.
        pub auth_none_gate: Option<Arc<StallGate>>,
        /// Holds the reply to a session channel open until the gate is released.
        pub channel_open_gate: Option<Arc<StallGate>>,
        /// Refuses every session channel open with this reason.
        pub refuse_channel_open: Option<ChannelRefusal>,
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
    }

    /// One session channel open the mock server refuses.
    #[derive(Clone)]
    pub struct ChannelRefusal {
        /// The numeric SSH failure code the client maps to a fixed sentence.
        pub code: u32,
        /// Text the server sends; the client must never repeat it.
        pub reason: String,
    }

    /// An SSH server that accepts one generated key and one password.
    pub struct MockSshServer {
        address: SocketAddr,
        fingerprint: String,
        key_pem: String,
        password: String,
        root: PathBuf,
        _root: tempfile::TempDir,
        join: tokio::task::JoinHandle<()>,
        connections: Arc<AtomicU64>,
        authentications: Arc<AtomicU64>,
        passwords: Arc<std::sync::Mutex<Vec<String>>>,
        signals: Arc<std::sync::Mutex<Vec<(String, std::time::Instant)>>>,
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
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let server_root = root_path.clone();
            let server_connections = Arc::clone(&connections);
            let server_authentications = Arc::clone(&authentications);
            let server_passwords = Arc::clone(&passwords);
            let server_signals = Arc::clone(&signals);
            let server_password = password.clone();
            let join = tokio::spawn(async move {
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .expect("a loopback listener");
                let address = listener.local_addr().expect("a bound address");
                let config = server::Config {
                    keys: vec![host_key],
                    auth_rejection_time: Duration::from_millis(1),
                    auth_rejection_time_initial: Some(Duration::ZERO),
                    ..server::Config::default()
                };
                let mut server = MockServer {
                    authorized,
                    password: server_password,
                    root: server_root,
                    connections: server_connections,
                    authentications: server_authentications,
                    passwords: server_passwords,
                    signals: server_signals,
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
        hooks: MockHooks,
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
            let channel = self.channels.lock().await.remove(&channel_id);
            let Some(channel) = channel else {
                session.channel_failure(channel_id)?;
                return Ok(());
            };
            session.channel_success(channel_id)?;
            if command.trim() == "!disconnect" {
                session.disconnect(Disconnect::ByApplication, "", "")?;
                return Ok(());
            }
            let root = self.root.clone();
            tokio::spawn(async move {
                run_command(channel, command, root).await;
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
            // A real host may close on TERM; keeping the channel alive proves
            // the client still escalates to KILL after the grace period.
            if matches!(signal, Sig::KILL) {
                session.close(channel)?;
            }
            Ok(())
        }
    }

    /// Runs one exec command through the local shell and pipes it to a channel.
    async fn run_command(channel: Channel<Msg>, command: String, root: PathBuf) {
        let mut child = match tokio::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .current_dir(root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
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
        let (mut read, write) = channel.split();
        let write = Arc::new(write);
        let stdin = child.stdin.take();
        let input = tokio::spawn(async move {
            let Some(mut stdin) = stdin else {
                return false;
            };
            let mut closed = false;
            while let Some(message) = read.wait().await {
                match message {
                    ChannelMsg::Data { data } => {
                        if stdin.write_all(&data).await.is_err() {
                            break;
                        }
                    }
                    ChannelMsg::Eof => break,
                    ChannelMsg::Close => {
                        closed = true;
                        break;
                    }
                    _ => {}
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
            Ok(Version::new())
        }

        async fn open(
            &mut self,
            id: u32,
            filename: String,
            pflags: OpenFlags,
            _attrs: FileAttributes,
        ) -> Result<Handle, Self::Error> {
            self.request().await?;
            let path = self.host_path(&filename)?;
            std::fs::OpenOptions::from(pflags)
                .open(&path)
                .map_err(|error| self.status(status_code(&error)))?;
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
            _handle: russh_sftp::protocol::SftpHandle,
            _attrs: FileAttributes,
        ) -> Result<Status, Self::Error> {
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
            let oldpath = self.host_path(&oldpath)?;
            let newpath = self.host_path(&newpath)?;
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
            _id: u32,
            _request: String,
            _data: Vec<u8>,
        ) -> Result<Packet, Self::Error> {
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
                match Path::new(path).strip_prefix(&self.root) {
                    Ok(relative) => relative.to_path_buf(),
                    Err(_) => return Err(self.status(StatusCode::PermissionDenied)),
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
