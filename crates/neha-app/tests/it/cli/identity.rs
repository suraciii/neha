//! Unified Control Plane sign-in, invitations, Sessions, and Space selection.

use std::io::Write as _;
#[cfg(feature = "postgres")]
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(feature = "postgres")]
use std::sync::RwLock;
use std::time::{Duration, Instant};

use neha::id::Id;
use serde_json::{Value, json};
use sha2::Digest as _;

use super::*;

/// Reads one `Key: ` line from Authenticator setup.
fn authenticator_code(output: &str, step_offset: u64) -> String {
    let secret = output
        .lines()
        .find_map(|line| line.strip_prefix("Key: "))
        .expect("the one-time Authenticator seed");
    let seed = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .expect("a base32 seed");
    neha_host::authenticator::code(&seed, neha_host::authenticator::unix_now() + step_offset)
}

/// Runs login with one piped input line, exercising the non-terminal prompt.
fn login_with_input(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
    input: &str,
) -> std::process::Output {
    let mut child = cli_command(home, credential)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("neha login starts");
    child
        .stdin
        .take()
        .expect("login stdin")
        .write_all(input.as_bytes())
        .expect("the prompt answer");
    child.wait_with_output().expect("neha login finishes")
}

/// A deployment whose first Account has joined and whose listener is stopped,
/// so a test can arrange linked identities in the Host store before restarting
/// it on the same port.
struct SeededDeployment {
    home: PathBuf,
    credential: PathBuf,
    url: String,
    port: u16,
    account: Id,
}

impl SeededDeployment {
    /// Joins the first Account as Owner, then stops the listener.
    fn new(directory: &Path) -> Self {
        let home = directory.join("home");
        let credential = directory.join("session").join("credential.json");
        let (server, url, invite) = serve(&home);
        let invite = invite.expect("a fresh deployment prints its setup link");
        run(&home, &credential, &["join", &invite, "--name", "Ada"]);
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&credential).expect("the saved credential"))
                .expect("the credential is JSON");
        let saved_url = saved["url"]
            .as_str()
            .expect("the saved deployment origin")
            .to_owned();
        let account = saved["account"]["id"]
            .as_str()
            .expect("the Account id")
            .parse()
            .expect("an Account identifier");
        let port = space_port(&url);
        drop(server);

        Self {
            home,
            credential,
            url: saved_url,
            port,
            account,
        }
    }

    /// Starts the listener again on the port the saved credential names.
    fn start(&mut self) -> SpaceProcess {
        let (server, _, _) = serve_on(&self.home, self.port);
        server
    }
}

/// Links one identity to an Account through the Host store the deployment kept.
fn seed_identity(
    home: &Path,
    account: Id,
    provider: &str,
    subject: &str,
    email: Option<&str>,
) -> Id {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a test runtime")
        .block_on(async {
            let store = neha_host::HostStore::open(home)
                .await
                .expect("the stopped deployment's Host store");
            store
                .link_identity(account, provider, subject, email)
                .await
                .expect("the linked identity")
                .id
        })
}

/// Creates a verified passwordless Account with one identity and a working
/// session, then saves the credential that session signs in with.
fn seed_external_account(
    home: &Path,
    credential: &Path,
    url: &str,
    token: &str,
    provider: &str,
    subject: &str,
    email: &str,
) -> Id {
    let token_hash: [u8; 32] = sha2::Sha256::digest(token.as_bytes()).into();
    let (account, identity) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a test runtime")
        .block_on(async {
            let store = neha_host::HostStore::open(home)
                .await
                .expect("the stopped deployment's Host store");
            let (account, _session) = store
                .create_identity_account(
                    provider,
                    subject,
                    email,
                    "External",
                    0,
                    "cli",
                    "test",
                    &token_hash,
                )
                .await
                .expect("the external Account");
            let identity = store
                .identities(account.id)
                .await
                .expect("the Account's identities")
                .into_iter()
                .next()
                .expect("the identity that created the Account")
                .id;

            (account, identity)
        });
    if let Some(parent) = credential.parent() {
        std::fs::create_dir_all(parent).expect("the credential directory");
    }
    std::fs::write(
        credential,
        serde_json::to_vec(&json!({
            "version": 1,
            "kind": "host",
            "url": url,
            "token": token,
            "account": account,
            "space_id": Value::Null,
            "spaces": [],
        }))
        .expect("the saved credential"),
    )
    .expect("the saved credential file");

    identity
}

/// Links one identity to an Account through a PostgreSQL Host store.
#[cfg(feature = "postgres")]
fn seed_identity_postgres(
    database_url: &str,
    account: Id,
    provider: &str,
    subject: &str,
    email: Option<&str>,
) -> Id {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a test runtime")
        .block_on(async {
            let store = neha_host::HostStore::open_postgres_url(database_url)
                .await
                .expect("the stopped deployment's PostgreSQL Host store");
            store
                .link_identity(account, provider, subject, email)
                .await
                .expect("the linked identity")
                .id
        })
}

/// The `[auth]` section of a deployment that signs in only through one
/// external provider.
#[cfg(feature = "postgres")]
const EXTERNAL_ONLY_AUTH: &str = "\
[auth]
password_login = false

[[auth.providers]]
id = \"corp\"
kind = \"oidc\"
display_name = \"Corp\"
client_id = \"cli-test-client\"
client_secret_env = \"NEHA_TEST_OIDC_SECRET\"
issuer = \"http://127.0.0.1:9\"
";

/// Keeps one loopback port bound across `neha serve --port 0` starts and
/// restarts, forwarding TCP connections to whichever backend is active.
#[cfg(feature = "postgres")]
struct LoopbackForwarder {
    port: u16,
    target: Arc<RwLock<Option<SocketAddr>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

#[cfg(feature = "postgres")]
impl LoopbackForwarder {
    async fn bind() -> Self {
        let (port, listeners) = bind_loopback_listeners().await;
        let target: Arc<RwLock<Option<SocketAddr>>> = Arc::new(RwLock::new(None));
        let tasks = listeners
            .into_iter()
            .map(|listener| {
                let target = Arc::clone(&target);
                tokio::spawn(async move {
                    loop {
                        let Ok((mut client, _)) = listener.accept().await else {
                            break;
                        };
                        let backend_addr = *target.read().expect("forwarder target");
                        if let Some(backend_addr) = backend_addr {
                            tokio::spawn(async move {
                                if let Ok(mut backend) =
                                    tokio::net::TcpStream::connect(backend_addr).await
                                {
                                    let _ =
                                        tokio::io::copy_bidirectional(&mut client, &mut backend)
                                            .await;
                                }
                            });
                        }
                    }
                })
            })
            .collect();
        Self {
            port,
            target,
            tasks,
        }
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn origin(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    fn set_target(&self, addr: Option<SocketAddr>) {
        *self.target.write().expect("forwarder target") = addr;
    }
}

#[cfg(feature = "postgres")]
impl Drop for LoopbackForwarder {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Sync wrapper around [`LoopbackForwarder`] for synchronous `#[test]` cases.
#[cfg(feature = "postgres")]
struct SyncLoopbackForwarder {
    forwarder: LoopbackForwarder,
    _runtime: tokio::runtime::Runtime,
}

#[cfg(feature = "postgres")]
impl SyncLoopbackForwarder {
    fn bind() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a forwarder runtime");
        let forwarder = runtime.block_on(LoopbackForwarder::bind());
        Self {
            forwarder,
            _runtime: runtime,
        }
    }

    fn origin(&self) -> String {
        self.forwarder.origin()
    }

    fn set_target(&self, addr: Option<SocketAddr>) {
        self.forwarder.set_target(addr);
    }
}

#[cfg(feature = "postgres")]
async fn bind_loopback_listeners() -> (u16, Vec<tokio::net::TcpListener>) {
    for _ in 0..128 {
        match tokio::net::TcpListener::bind("[::1]:0").await {
            Ok(ipv6) => {
                let port = ipv6.local_addr().expect("a local IPv6 address").port();
                if let Ok(ipv4) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                    return (port, vec![ipv6, ipv4]);
                }
            }
            Err(_) => {
                let ipv4 = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("a local IPv4 listener");
                let port = ipv4.local_addr().expect("a local IPv4 address").port();
                return (port, vec![ipv4]);
            }
        }
    }
    panic!("no port is free on both loopback address families")
}

/// Starts a Hosted deployment that admits no password on an ephemeral loopback
/// port behind `forwarder`, and returns its one-time setup link on a fresh
/// home.
#[cfg(feature = "postgres")]
fn serve_external_only(
    home: &Path,
    forwarder: &SyncLoopbackForwarder,
    pg: &crate::pg_fixture::StandalonePg,
) -> (SpaceProcess, Option<String>) {
    std::fs::create_dir_all(home.join("host")).expect("the Host configuration directory");
    std::fs::write(home.join("host").join("config.toml"), EXTERNAL_ONLY_AUTH)
        .expect("the Host authentication configuration");
    let public_url = forwarder.origin();
    let (server, url, setup) = serve_with_environment(
        home,
        &[
            ("NEHA_DEPLOYMENT_MODE", "standalone"),
            ("NEHA_DATABASE_URL", &pg.runtime_url),
            ("NEHA_PG_INIT_DATABASE_URL", &pg.owner_url),
            ("NEHA_PG_RUNTIME_ROLE", &pg.role),
            ("NEHA_PUBLIC_URL", &public_url),
            ("NEHA_TEST_OIDC_SECRET", "test-client-secret"),
        ],
    );
    let backend_addr = url
        .strip_prefix("http://")
        .expect("an http listening URL")
        .parse::<SocketAddr>()
        .expect("a listening socket address");
    forwarder.set_target(Some(backend_addr));
    (server, setup)
}

/// Writes a copy of one saved sign-in that reaches the deployment through
/// another origin.
fn credential_through(original: &Path, destination: &Path, url: &str) {
    let mut saved: Value =
        serde_json::from_slice(&std::fs::read(original).expect("the saved credential"))
            .expect("the credential is JSON");
    saved["url"] = json!(url);
    std::fs::create_dir_all(destination.parent().expect("a credential directory"))
        .expect("the credential directory");
    std::fs::write(
        destination,
        serde_json::to_vec(&saved).expect("the saved credential"),
    )
    .expect("the saved credential file");
}

/// Forwards a CLI request to a deployment the way a reverse proxy on another
/// origin would: the deployment sees its own `Host` and the client's `Origin`.
async fn foreign_proxy(upstream: &str) -> (String, tokio::task::JoinHandle<()>) {
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{Request, StatusCode, header};
    use axum::response::Response;

    async fn forward(State(upstream): State<String>, request: Request<Body>) -> Response {
        let path = request
            .uri()
            .path_and_query()
            .map_or_else(|| "/".to_owned(), |query| query.as_str().to_owned());
        let mut outbound =
            reqwest::Client::new().request(request.method().clone(), format!("{upstream}{path}"));
        if let Some(origin) = request.headers().get(header::ORIGIN) {
            outbound = outbound.header("origin", origin.clone());
        }
        if let Some(authorization) = request.headers().get(header::AUTHORIZATION) {
            outbound = outbound.header("authorization", authorization.clone());
        }
        let Ok(response) = outbound.send().await else {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::empty())
                .expect("a gateway response");
        };
        let status =
            StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let body = response.bytes().await.unwrap_or_default();
        Response::builder()
            .status(status)
            .body(Body::from(body))
            .expect("a forwarded response")
    }

    let router = axum::Router::new()
        .fallback(forward)
        .with_state(upstream.to_owned());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a proxy listener");
    let address = listener.local_addr().expect("the proxy address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{address}"), task)
}

#[test]
fn a_trace_level_never_logs_the_saved_bearer_token() {
    let directory = tempfile::tempdir().expect("directory");
    let (_server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&credential).expect("the credential file"))
            .expect("the credential is JSON");
    let token = saved["token"].as_str().expect("a Host token").to_owned();
    assert_eq!(saved["version"], json!(1));
    assert_eq!(saved["kind"], json!("host"));
    assert!(saved["space_id"].is_string(), "{saved}");
    assert!(!token.is_empty());

    let output = Command::new(BIN)
        .args(["bot", "list"])
        .env("NEHA_HOME", &home)
        .env("NEHA_CREDENTIAL", &credential)
        .env("NEHA_PASSWORD", PASSWORD)
        .env("NEHA_LOG", "trace")
        .output()
        .expect("neha runs");
    assert!(
        output.status.success(),
        "`neha bot list` failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains(&token),
        "the bearer token appeared in trace logs"
    );
    assert!(!stderr.is_empty(), "the trace run wrote no diagnostic");
    for line in stderr.lines() {
        let value: Value = serde_json::from_str(line).unwrap_or_else(|error| {
            panic!("a dependency wrote a non-diagnostic line: {line}: {error}")
        });
        assert!(
            value["event"].is_string(),
            "a line without an event: {value}"
        );
    }
}

#[test]
fn local_setup_invites_a_account_and_switches_roles_without_email() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let owner = directory.path().join("owner").join("credential.json");
    let member = directory.path().join("member").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("the one-time Setup link");

    run(&home, &owner, &["join", &setup, "--name", "Owner"]);
    assert!(run(&home, &owner, &["whoami"]).contains("Account: Owner"));
    assert!(run(&home, &owner, &["whoami"]).contains("Membership: owner"));
    let created = run(
        &home,
        &owner,
        &["invitation", "create", "--for", "Teammate"],
    );
    let invitation = created
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .expect("the one-time Space invitation");
    assert!(invitation.contains("/space-invite#"), "{invitation}");
    let listed = run(&home, &owner, &["invitation", "list"]);
    let row = listed
        .lines()
        .find(|line| line.contains("Teammate"))
        .unwrap_or_else(|| panic!("the link invitation is listed:\n{listed}"));
    assert!(row.contains("link"), "{row}");
    let created_json = run(
        &home,
        &owner,
        &["invitation", "create", "--for", "JSON Link", "--json"],
    );
    let answer: Value = serde_json::from_str(&created_json).expect("the link invitation JSON");
    assert!(
        answer["url"]
            .as_str()
            .is_some_and(|url| url.contains("/space-invite#")),
        "a link invitation keeps its one-time URL in --json: {answer}"
    );
    assert_eq!(answer["invitation"]["kind"], "link");
    assert_eq!(answer["invitation"]["label"], "JSON Link");

    run(&home, &member, &["join", invitation, "--name", "Teammate"]);
    let who = run(&home, &member, &["whoami"]);
    assert!(who.contains("Account: Teammate"), "{who}");
    assert!(who.contains("Membership: member"), "{who}");
    let users = run(&home, &owner, &["user", "list"]);
    assert!(
        users.contains("owner") && users.contains("Owner"),
        "{users}"
    );
    assert!(
        users.contains("member") && users.contains("Teammate"),
        "{users}"
    );

    run(&home, &owner, &["user", "role", "Teammate", "admin"]);
    assert!(
        run(&home, &member, &["whoami"]).contains("Membership: admin"),
        "the role is read live from the selected Space"
    );
    assert!(run(&home, &owner, &["space", "list"]).contains("default"));
    assert!(run(&home, &owner, &["logout"]).contains("Signed out"));
    assert!(!owner.exists(), "logout removes the unified credential");
    assert!(
        run(&home, &member, &["whoami"]).contains("Account: Teammate"),
        "one Account's logout does not end another Account's Session"
    );
}

#[test]
fn local_setup_refuses_direct_invitations_with_a_link_hint() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("owner").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("the one-time Setup link");
    run(&home, &credential, &["join", &setup, "--name", "Owner"]);

    let refused = cli(
        &home,
        &credential,
        &["invitation", "create", "--to", "Ghost", "--json"],
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("direct_invitations_unavailable"),
        "{stderr}"
    );
    assert!(
        stderr.contains("direct invitations are not available on this deployment"),
        "{stderr}"
    );
    assert!(
        stderr.contains("create an invitation link instead"),
        "{stderr}"
    );
    assert!(!stderr.contains("space-invite#"), "{stderr}");

    assert_eq!(
        run(&home, &credential, &["invitation", "list"]).trim(),
        "No invitations yet."
    );

    let received = run(&home, &credential, &["invitation", "received", "--json"]);
    let inbox: Value = serde_json::from_str(&received).expect("the inbox JSON");
    assert_eq!(
        inbox,
        json!({"invitations": []}),
        "the Owner is not the recipient"
    );
}

#[test]
fn totp_prompt_completes_password_login_and_logout_needs_no_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("the Setup link");
    let root = reqwest::Url::parse(&setup)
        .unwrap()
        .origin()
        .ascii_serialization();
    run(&home, &credential, &["join", &setup, "--name", "Owner"]);
    let started = run(&home, &credential, &["authenticator", "setup"]);
    let code = authenticator_code(&started, 0);
    run(&home, &credential, &["authenticator", "confirm", &code]);
    run(&home, &credential, &["logout"]);

    let next_code = authenticator_code(&started, 30);
    let output = login_with_input(
        &home,
        &credential,
        &["login", "--url", &root, "--name", "Owner"],
        &format!("{next_code}\n"),
    );
    assert!(
        output.status.success(),
        "TOTP login failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(" six-digit code from the Authenticator:"),
        "{stdout}"
    );
    assert!(stdout.contains("Signed in to"), "{stdout}");
    assert!(run(&home, &credential, &["whoami"]).contains("Membership: owner"));
    run(&home, &credential, &["logout", "--all"]);
    assert!(!credential.exists());
}

#[test]
fn device_code_login_saves_a_host_session_after_approval() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let owner = directory.path().join("owner").join("credential.json");
    let terminal = directory.path().join("terminal").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("the Setup link");
    let root = reqwest::Url::parse(&setup)
        .unwrap()
        .origin()
        .ascii_serialization();
    run(&home, &owner, &["join", &setup, "--name", "Owner"]);

    let mut child = cli_command(&home, &terminal)
        .args(["login", "--url", &root, "--device-code"])
        .env("NEHA_SESSION_NAME", "test-terminal")
        .env("HOSTNAME", "test-machine")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("device login starts");
    let lines = line_reader(child.stdout.take().unwrap());
    let code = lines
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .strip_prefix("  Code  ")
        .unwrap()
        .to_owned();
    let open = lines.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(open.starts_with("  Open  "), "{open}");
    assert!(open.contains("/device?code="), "{open}");
    let _ = lines.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        lines.recv_timeout(Duration::from_secs(10)).unwrap(),
        "  Approve the sign-in there. The code works once and expires in 15 minutes."
    );
    let _ = lines.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        lines.recv_timeout(Duration::from_secs(10)).unwrap(),
        "Waiting for approval…"
    );
    let approved = run(&home, &owner, &["device", "approve", &code]);
    assert!(
        approved.contains("Approved a sign-in for Owner"),
        "{approved}"
    );
    let mut output = String::new();
    read_until(&lines, &mut output, "Approved — signing in…");
    read_until(
        &lines,
        &mut output,
        &format!("Signed in to {root} as Owner."),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "device login failed: {output}");
    assert!(run(&home, &terminal, &["whoami"]).contains("Account: Owner"));
    let sessions = run(&home, &owner, &["session", "list"]);
    assert!(
        sessions.contains("cli (test-machine · test-terminal)"),
        "{sessions}"
    );
}

#[test]
fn a_retired_local_credential_asks_the_user_to_sign_in_again() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    std::fs::create_dir_all(directory.path().join("session")).unwrap();
    std::fs::write(
        &credential,
        serde_json::to_vec(&json!({
            "url": "http://127.0.0.1:7337",
            "token": "retired-local-token",
            "account": {
                "id": neha::id::Id::new().to_string(),
                "display_name": "Owner",
                "is_admin": true,
            },
        }))
        .unwrap(),
    )
    .unwrap();
    let output = cli(&home, &credential, &["whoami"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("retired local Space sign-in"), "{stderr}");
    assert!(stderr.contains("neha login --url"), "{stderr}");
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_multi_space_deployment_selects_each_space_from_one_host_session() {
    let Some(pg) = crate::pg_fixture::StandalonePg::new().await else {
        eprintln!("skipping Standalone PostgreSQL test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    let forwarder = LoopbackForwarder::bind().await;
    let port = forwarder.port();
    let root = forwarder.origin();
    let mut child = Command::new(BIN)
        .args([
            "serve",
            "--multi-space",
            "--domain",
            "localhost",
            "--port",
            "0",
        ])
        .env("NEHA_HOME", &home)
        .env("NEHA_DEPLOYMENT_MODE", "standalone")
        .env("NEHA_DATABASE_URL", &pg.runtime_url)
        .env("NEHA_PG_INIT_DATABASE_URL", &pg.owner_url)
        .env("NEHA_PG_RUNTIME_ROLE", &pg.role)
        .env("NEHA_PUBLIC_URL", &root)
        .env("NEHA_BIND", "127.0.0.1")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let lines = line_reader(child.stdout.take().unwrap());
    let mut backend_addr = None;
    loop {
        let line = lines.recv_timeout(Duration::from_secs(10)).unwrap();
        if let Some(addr) = line.strip_prefix("Neha is listening on http://") {
            backend_addr = Some(
                addr.trim()
                    .parse::<SocketAddr>()
                    .expect("a listening socket address"),
            );
        }
        if line.starts_with("Root domain:") {
            break;
        }
    }
    forwarder.set_target(Some(backend_addr.expect("the listening address")));
    let token = std::fs::read_to_string(home.join("host/operator-token"))
        .expect("the one-time Operator token");
    let client = reqwest::Client::new();
    let setup = client
        .post(format!("{root}/api/host/setup"))
        .header(reqwest::header::ORIGIN, &root)
        .json(&json!({
            "token": token.trim(),
            "email": "owner@example.com",
            "display_name": "Owner",
            "password": PASSWORD,
        }))
        .send()
        .await
        .unwrap();
    assert!(setup.status().is_success(), "{}", setup.status());
    drop(setup);

    let login = cli(
        &home,
        &credential,
        &["login", "--url", &root, "--name", "owner@example.com"],
    );
    assert!(
        login.status.success(),
        "{}",
        String::from_utf8_lossy(&login.stderr)
    );
    for (name, address) in [("Home", "home"), ("Work", "work")] {
        let created = cli(
            &home,
            &credential,
            &["space", "create", name, "--address", address],
        );
        assert!(
            created.status.success(),
            "{}",
            String::from_utf8_lossy(&created.stderr)
        );
    }
    let saved: Value = serde_json::from_slice(&std::fs::read(&credential).unwrap()).unwrap();
    let token = saved["token"].as_str().unwrap();
    let home_space = saved["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|space| space["address"] == "home")
        .unwrap();
    let entered = client
        .post(format!(
            "{root}/api/host/spaces/{}/enter",
            home_space["id"].as_str().unwrap()
        ))
        .bearer_auth(token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(entered.status().is_success(), "enter: {}", entered.status());
    drop(entered);
    let me = client
        .get(format!("http://home.localhost:{port}/api/me"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    let status = me.status();
    let body = me.text().await.unwrap();
    assert!(status.is_success(), "Space bearer auth: {status} {body}");
    for address in ["home", "work"] {
        let selected = cli(&home, &credential, &["space", "use", address]);
        assert!(
            selected.status.success(),
            "{}",
            String::from_utf8_lossy(&selected.stderr)
        );
        let who = cli(&home, &credential, &["whoami"]);
        assert!(
            who.status.success(),
            "{address}: {}",
            String::from_utf8_lossy(&who.stderr)
        );
        assert!(
            String::from_utf8_lossy(&who.stdout)
                .contains(&format!("http://{address}.localhost:{port}")),
            "{}",
            String::from_utf8_lossy(&who.stdout)
        );
    }
    let saved: Value = serde_json::from_slice(&std::fs::read(&credential).unwrap()).unwrap();
    assert_eq!(saved["spaces"].as_array().unwrap().len(), 2);
    assert!(!saved["token"].as_str().unwrap().is_empty());

    let invited = cli(&home, &credential, &["operator", "invite", "--quota", "2"]);
    assert!(invited.status.success(), "{invited:?}");
    let link = String::from_utf8_lossy(&invited.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .expect("the Account invitation")
        .to_owned();
    let invitee = directory.path().join("invitee.json");
    let joined = Command::new(BIN)
        .args(["join", &link])
        .env("NEHA_CREDENTIAL", &invitee)
        .env("NEHA_EMAIL", "invitee@example.com")
        .env("NEHA_DISPLAY_NAME", "Invitee")
        .env("NEHA_PASSWORD", PASSWORD)
        .output()
        .unwrap();
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let who = cli(&home, &invitee, &["whoami"]);
    assert!(who.status.success(), "{who:?}");
    assert!(String::from_utf8_lossy(&who.stdout).contains("Account: Invitee"));
    assert!(!String::from_utf8_lossy(&who.stdout).contains("Space:"));

    let space_invite = cli(
        &home,
        &credential,
        &["invitation", "create", "--for", "Hosted teammate"],
    );
    assert!(space_invite.status.success(), "{space_invite:?}");
    let link = String::from_utf8_lossy(&space_invite.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .expect("the Space invitation")
        .to_owned();
    let teammate = directory.path().join("teammate.json");
    let joined = Command::new(BIN)
        .args(["join", &link])
        .env("NEHA_CREDENTIAL", &teammate)
        .env("NEHA_EMAIL", "teammate@example.com")
        .env("NEHA_DISPLAY_NAME", "Teammate")
        .env("NEHA_PASSWORD", PASSWORD)
        .output()
        .unwrap();
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let who = cli(&home, &teammate, &["whoami"]);
    assert!(who.status.success(), "{who:?}");
    assert!(String::from_utf8_lossy(&who.stdout).contains("Account: Teammate"));
    assert!(String::from_utf8_lossy(&who.stdout).contains("Space name: Work"));
    assert!(String::from_utf8_lossy(&who.stdout).contains("Membership: member"));
    let _ = child.kill();
    let _ = child.wait();
    pg.cleanup().await;
}

#[test]
fn account_identities_list_names_the_links_of_the_signed_in_account() {
    let directory = tempfile::tempdir().expect("directory");
    let mut deployment = SeededDeployment::new(directory.path());

    let server = deployment.start();
    let empty = run(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "list"],
    );
    assert_eq!(
        empty.trim(),
        "This Account has no linked external identities."
    );
    drop(server);

    let identity = seed_identity(
        &deployment.home,
        deployment.account,
        "corp",
        "ada-subject",
        Some("ada@example.com"),
    );
    let _server = deployment.start();
    let listed = run(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "list"],
    );
    assert!(listed.contains(&identity.to_string()), "{listed}");
    assert!(listed.contains("corp"), "{listed}");
    assert!(listed.contains("ada@example.com"), "{listed}");
    assert!(listed.contains("linked "), "{listed}");

    let answer: Value = serde_json::from_str(&run(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "list", "--json"],
    ))
    .expect("the JSON answer");
    let identities = answer["identities"].as_array().expect("one identity list");
    assert_eq!(identities.len(), 1, "{answer}");
    assert_eq!(identities[0]["id"], json!(identity.to_string()));
    assert_eq!(identities[0]["provider_id"], json!("corp"));
    assert_eq!(identities[0]["kind"], json!("oidc"));
    assert_eq!(identities[0]["display_name"], json!("corp"));
    assert_eq!(identities[0]["email"], json!("ada@example.com"));
    assert!(identities[0]["created_at"].as_i64().is_some(), "{answer}");
}

#[test]
fn account_identities_unlink_removes_one_link_after_confirmation() {
    let directory = tempfile::tempdir().expect("directory");
    let mut deployment = SeededDeployment::new(directory.path());
    let identity = seed_identity(
        &deployment.home,
        deployment.account,
        "corp",
        "ada-subject",
        Some("ada@example.com"),
    );
    let _server = deployment.start();
    let identity_text = identity.to_string();

    let refused = cli(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "unlink", &identity_text],
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("pass --yes"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        run(
            &deployment.home,
            &deployment.credential,
            &["account", "identities", "list"],
        )
        .contains(&identity_text),
        "the unconfirmed unlink removed the identity"
    );

    let removed = run(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "unlink", &identity_text, "--yes"],
    );
    assert_eq!(
        removed.trim(),
        format!("Unlinked the external identity {identity_text}.")
    );
    assert_eq!(
        run(
            &deployment.home,
            &deployment.credential,
            &["account", "identities", "list"],
        )
        .trim(),
        "This Account has no linked external identities."
    );

    let unknown = Id::new();
    let unknown_text = unknown.to_string();
    let missing = cli(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "unlink", &unknown_text, "--yes"],
    );
    assert!(!missing.status.success());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(
        stderr.contains(&format!(
            "identity {unknown_text} is not linked to this Account"
        )),
        "{stderr}"
    );
}

#[test]
fn unlinking_the_last_sign_in_method_is_refused_with_a_way_forward() {
    let directory = tempfile::tempdir().expect("directory");
    let mut deployment = SeededDeployment::new(directory.path());
    let identity = seed_external_account(
        &deployment.home,
        &deployment.credential,
        &deployment.url,
        "external-account-token",
        "corp",
        "external-subject",
        "external@example.com",
    );
    let _server = deployment.start();
    let identity_text = identity.to_string();

    let listed = run(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "list"],
    );
    assert!(listed.contains(&identity_text), "{listed}");

    let refused = cli(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "unlink", &identity_text, "--yes"],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("is the only way this Account can sign in"),
        "{stderr}"
    );
    assert!(stderr.contains("neha password"), "{stderr}");
    assert!(stderr.contains("passkey"), "{stderr}");
    assert!(
        run(
            &deployment.home,
            &deployment.credential,
            &["account", "identities", "list"],
        )
        .contains(&identity_text),
        "the refused unlink removed the Account's only way in"
    );
}

#[cfg(feature = "postgres")]
#[test]
fn a_passwordless_deployment_login_guides_the_device_code() {
    let Some(pg) = crate::pg_fixture::StandalonePg::new_sync() else {
        eprintln!("skipping Standalone PostgreSQL test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().expect("directory");
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let forwarder = SyncLoopbackForwarder::bind();
    let root = forwarder.origin();
    let (server, _) = serve_external_only(&home, &forwarder, &pg);

    let refused = cli(&home, &credential, &["login", "--url", &root]);
    assert!(!refused.status.success(), "a password signed in nowhere");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("signs in with an external identity in the browser"),
        "{stderr}"
    );
    assert!(
        stderr.contains(&format!("neha login --device-code --url {root}")),
        "{stderr}"
    );
    let stdout = String::from_utf8_lossy(&refused.stdout);
    assert!(
        !stdout.contains("Email:") && !stdout.contains("Password:"),
        "the refused login prompted for credentials it cannot use: {stdout}"
    );
    assert!(
        !credential.exists(),
        "the refused password login saved a credential"
    );

    // The guidance names a way in this deployment really offers.
    let mut child = cli_command(&home, &credential)
        .args(["login", "--url", &root, "--device-code"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("the device login starts");
    let lines = line_reader(child.stdout.take().unwrap());
    let code = lines
        .recv_timeout(Duration::from_secs(10))
        .expect("the device code");
    assert!(code.starts_with("  Code  "), "{code}");
    let open = lines
        .recv_timeout(Duration::from_secs(10))
        .expect("the approval link");
    assert!(open.starts_with("  Open  "), "{open}");
    assert!(open.contains("/device?code="), "{open}");
    let _ = child.kill();
    let _ = child.wait();
    drop(server);
    pg.cleanup_sync();
}

#[cfg(feature = "postgres")]
#[test]
fn a_passwordless_deployment_unlink_names_the_methods_it_can_offer() {
    let Some(pg) = crate::pg_fixture::StandalonePg::new_sync() else {
        eprintln!("skipping Standalone PostgreSQL test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().expect("directory");
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let forwarder = SyncLoopbackForwarder::bind();
    let (server, setup) = serve_external_only(&home, &forwarder, &pg);
    let setup = setup.expect("a fresh deployment prints its setup link");
    let joined = cli_command(&home, &credential)
        .args(["join", &setup, "--name", "Owner"])
        .env("NEHA_EMAIL", "owner@example.com")
        .output()
        .expect("neha join runs");
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    drop(server);
    forwarder.set_target(None);
    let saved: Value = serde_json::from_slice(&std::fs::read(&credential).expect("the credential"))
        .expect("the credential is JSON");
    let account = saved["account"]["id"]
        .as_str()
        .expect("the Account id")
        .parse()
        .expect("an Account identifier");
    let identity = seed_identity_postgres(
        &pg.runtime_url,
        account,
        "corp",
        "owner-subject",
        Some("owner@example.com"),
    );
    let server = serve_external_only(&home, &forwarder, &pg);
    let identity_text = identity.to_string();

    let refused = cli(
        &home,
        &credential,
        &["account", "identities", "unlink", &identity_text, "--yes"],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("is the only way this Account can sign in"),
        "{stderr}"
    );
    assert!(
        stderr.contains(
            "add another sign-in method in the browser (a passkey or another external provider)"
        ),
        "{stderr}"
    );
    assert!(
        !stderr.contains("neha password"),
        "the advice named a command the deployment refuses: {stderr}"
    );
    let listed = run(&home, &credential, &["account", "identities", "list"]);
    assert!(
        listed.contains(&identity_text),
        "the refused unlink removed the Account's only way in"
    );
    drop(server);
    pg.cleanup_sync();
}

#[test]
fn a_foreign_origin_unlink_reports_the_deployment_refusal() {
    let directory = tempfile::tempdir().expect("directory");
    let mut deployment = SeededDeployment::new(directory.path());
    let identity = seed_identity(
        &deployment.home,
        deployment.account,
        "corp",
        "ada-subject",
        Some("ada@example.com"),
    );
    let _server = deployment.start();
    let identity_text = identity.to_string();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a test runtime");
    let (proxy_url, _proxy) = runtime.block_on(foreign_proxy(&deployment.url));
    let foreign = directory.path().join("foreign").join("credential.json");
    credential_through(&deployment.credential, &foreign, &proxy_url);

    let home = deployment.home.clone();
    let identity_argument = identity_text.clone();
    let refused = runtime.block_on(async move {
        tokio::task::spawn_blocking(move || {
            cli(
                &home,
                &foreign,
                &[
                    "account",
                    "identities",
                    "unlink",
                    &identity_argument,
                    "--yes",
                ],
            )
        })
        .await
        .expect("the CLI run")
    });
    assert!(!refused.status.success(), "a foreign origin unlinked it");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains(
            "the deployment refused (forbidden): the request did not come from this deployment"
        ),
        "{stderr}"
    );
    assert!(
        run(
            &deployment.home,
            &deployment.credential,
            &["account", "identities", "list"],
        )
        .contains(&identity_text),
        "the refused unlink removed the identity"
    );

    // The same request through the deployment's own origin removes the link,
    // so the refusal above is the origin and not the request.
    let removed = run(
        &deployment.home,
        &deployment.credential,
        &["account", "identities", "unlink", &identity_text, "--yes"],
    );
    assert_eq!(
        removed.trim(),
        format!("Unlinked the external identity {identity_text}.")
    );
}
