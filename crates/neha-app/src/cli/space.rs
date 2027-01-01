//! The `neha serve` command and the Space lifecycle it runs.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use clap::{Args, ValueEnum};
use neha_space::Home;
use tokio::net::TcpListener;

use neha_computer_daemon::signals;

/// How one served process ended: a requested stop or an internal failure.
enum ServeExit {
    Stop(std::io::Result<signals::StopReason>),
    Fatal(&'static str),
}

/// Waits for the Desktop shell to close this Space's stdin stop pipe.
async fn wait_for_desktop_stop(desktop_stop: Option<tokio::sync::oneshot::Receiver<()>>) {
    match desktop_stop {
        Some(closed) => {
            let _ = closed.await;
        }
        None => std::future::pending::<()>().await,
    }
}

#[derive(Args)]
pub(super) struct Serve {
    /// The Cluster component this process runs; all keeps the existing behavior.
    #[arg(long, value_enum, default_value_t = Role::All)]
    pub(super) role: Role,
    /// The loopback port; 0 picks a free one.
    #[arg(long, default_value_t = 7337)]
    port: u16,
    /// The browser client directory; defaults to NEHA_UI_DIR, ui/dist, or a sibling installed UI.
    #[arg(long)]
    ui: Option<std::path::PathBuf>,
    /// The public domain users reach through a TLS proxy, such as
    /// neha.example.com; defaults to NEHA_DOMAIN. Use NEHA_PUBLIC_URL for
    /// a full https origin.
    #[arg(long)]
    domain: Option<String>,
    /// Host many Spaces from this deployment: the root domain signs in and
    /// each Space answers on its own subdomain. Without this flag, serve runs
    /// the unified single-Space runtime on one origin.
    #[arg(long)]
    multi_space: bool,
    /// Connect this Local single-Space serve through a relay: "official" or
    /// an https relay origin; defaults to NEHA_RELAY_URL.
    #[arg(long, value_name = "OFFICIAL|URL")]
    relay: Option<String>,
    /// File holding the relay invite token; defaults to NEHA_RELAY_TOKEN.
    /// There is deliberately no plaintext --relay-token flag.
    #[arg(long, value_name = "PATH")]
    relay_token_file: Option<std::path::PathBuf>,
    /// Turn on self-hosted direct access for this Local single-Space server.
    /// Devices pair with a one-time connect code and then reach the Space over
    /// iroh without the public web tunnel.
    #[arg(long)]
    direct: bool,
    /// Connect direct access through a self-hosted HTTPS relay; defaults to
    /// NEHA_DIRECT_RELAY.
    #[arg(long, value_name = "URL")]
    direct_relay: Option<String>,
    /// File holding the static token for a token-mode direct relay; defaults
    /// to NEHA_DIRECT_RELAY_TOKEN. There is deliberately no plaintext
    /// --direct-relay-token flag.
    #[arg(long, value_name = "PATH")]
    direct_relay_token_file: Option<std::path::PathBuf>,
    /// Pins the direct relay's CA certificate by its SHA-256 (64 hex digits).
    #[arg(long, value_name = "HEX")]
    direct_ca_sha256: Option<String>,
}

/// The component selected by `neha serve --role`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub(super) enum Role {
    /// Run the existing combined server.
    #[default]
    All,
    /// Run only the stateless root-domain control plane.
    Host,
    /// Run only delegated Space handlers.
    Space,
    /// Run only the streaming Cluster Gateway.
    Gateway,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Host => "host",
            Self::Space => "space",
            Self::Gateway => "gateway",
        }
    }
}

fn validate_role_for_deployment(role: Role, deployment: neha_space::DeploymentMode) -> Result<()> {
    if role != Role::All && !deployment.is_cluster() {
        bail!(
            "--role {} requires NEHA_DEPLOYMENT_MODE=cluster",
            role.as_str()
        );
    }
    Ok(())
}

fn push_exe_ui_candidates(candidates: &mut Vec<std::path::PathBuf>, exe_path: &std::path::Path) {
    if let Some(exe_dir) = exe_path.parent() {
        candidates.push(exe_dir.join("ui"));
        if let Some(prefix) = exe_dir.parent() {
            candidates.push(prefix.join("share").join("neha").join("ui"));
        }
    }
}

fn resolve_ui_dir(
    cli_ui: Option<std::path::PathBuf>,
    env_ui: Option<std::ffi::OsString>,
    cwd: Option<&std::path::Path>,
    exe_path: Option<&std::path::Path>,
) -> Result<Option<std::path::PathBuf>> {
    let explicit = cli_ui.or_else(|| {
        env_ui
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from)
    });
    if let Some(path) = explicit {
        if !path.join("index.html").is_file() {
            bail!("the browser client at {} has no index.html", path.display());
        }
        return Ok(Some(path));
    }

    let mut candidates = Vec::with_capacity(5);
    candidates.push(match cwd {
        Some(dir) => dir.join("ui").join("dist"),
        None => std::path::PathBuf::from("ui").join("dist"),
    });
    if let Some(exe_path) = exe_path {
        push_exe_ui_candidates(&mut candidates, exe_path);
        if let Ok(canonical) = std::fs::canonicalize(exe_path)
            && canonical != exe_path
        {
            push_exe_ui_candidates(&mut candidates, &canonical);
        }
    }

    Ok(candidates
        .into_iter()
        .find(|path| path.join("index.html").is_file()))
}

pub(super) async fn run(command: Serve) -> Result<()> {
    let Serve {
        port,
        ui,
        domain,
        multi_space,
        role,
        relay,
        relay_token_file,
        direct,
        direct_relay,
        direct_relay_token_file,
        direct_ca_sha256,
    } = command;
    // Register before the home opens or the listener binds: a service manager
    // that reads readiness and stops at once must still reach this handler.
    let mut stop = signals::Stop::install().context("cannot listen for a stop signal")?;
    let desktop_stop = crate::computer::desktop_stdin_eof_signal();
    if role == Role::Gateway {
        return run_gateway(port, stop, desktop_stop).await;
    }
    let current_dir = std::env::current_dir().ok();
    let current_exe = std::env::current_exe().ok();
    let ui = resolve_ui_dir(
        ui,
        std::env::var_os("NEHA_UI_DIR"),
        current_dir.as_deref(),
        current_exe.as_deref(),
    )?;
    let domain = match domain.or_else(|| std::env::var("NEHA_DOMAIN").ok()) {
        Some(value) => {
            let value = value.trim().to_owned();
            if value.is_empty() {
                bail!("--domain needs a host");
            }
            Some(value)
        }
        None => None,
    };
    if let Some(domain) = &domain
        && (domain.contains("://")
            || domain.contains('/')
            || domain.contains('?')
            || domain.contains('#'))
    {
        bail!("--domain takes a host[:port], not a URL or path");
    }
    let env_public_url = match std::env::var("NEHA_PUBLIC_URL") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => bail!("NEHA_PUBLIC_URL is not usable: {error}"),
    };
    let multi_space =
        multi_space || std::env::var("NEHA_MULTI_SPACE").is_ok_and(|value| value == "1");
    if multi_space && domain.is_none() {
        bail!("a multi-Space deployment needs --domain or NEHA_DOMAIN");
    }
    // Every topology starts the same Deployment runtime. SingleOrigin is the
    // default; --multi-space selects the subdomain router and directory UX.
    let home = Home::resolve_from_env()
        .context("NEHA_HOME is not set; set it to the deployment's data directory")?;
    neha_host::reject_legacy_home(home.root())
        .context("the old flat Space layout cannot be started")?;
    let normalized_domain = domain
        .as_deref()
        .map(|raw| neha::routing::normalize_domain(raw.split(':').next().unwrap_or(raw)));
    let mut plan = neha_space::DeploymentPlan::from_root_env(
        home.root(),
        multi_space,
        normalized_domain.as_deref(),
        role != Role::Host,
    )
    .context("the deployment configuration is invalid")?;
    let deployment = plan.deployment;
    validate_role_for_deployment(role, deployment)?;
    // A Local Space is this computer's Space, so a brand-new one starts with
    // the computer's own name. Hosted deployments never learn this machine's
    // hostname: their default Space stays the Owner's display name.
    if deployment == neha_space::DeploymentMode::Local {
        plan.default_local_space_name = crate::computer::detected_machine_name();
    }
    let relay = relay.or_else(|| env_setting("NEHA_RELAY_URL"));
    if relay_token_file.is_some() && relay.is_none() {
        bail!("--relay-token-file needs --relay or NEHA_RELAY_URL");
    }
    let direct_relay = direct_relay
        .map(|value| value.trim().to_owned())
        .or_else(|| env_setting("NEHA_DIRECT_RELAY"));
    if !direct
        && (direct_relay.is_some()
            || direct_relay_token_file.is_some()
            || direct_ca_sha256.is_some())
    {
        bail!("direct relay flags need --direct");
    }
    if direct_relay_token_file.is_some() && direct_relay.is_none() {
        bail!("--direct-relay-token-file needs --direct-relay or NEHA_DIRECT_RELAY");
    }
    if direct_ca_sha256.is_some() && direct_relay.is_none() {
        bail!("--direct-ca-sha256 needs --direct-relay or NEHA_DIRECT_RELAY");
    }
    let direct_options = if direct {
        if multi_space || deployment != neha_space::DeploymentMode::Local {
            bail!("--direct is only available to a Local single-Space deployment");
        }
        if role != Role::All {
            bail!("--direct requires --role all");
        }
        if let Some(url) = &direct_relay
            && !url.starts_with("https://")
        {
            bail!("--direct-relay must be an https origin");
        }
        let relay_token = match &direct_relay_token_file {
            Some(path) => {
                let text = std::fs::read_to_string(path).with_context(|| {
                    format!(
                        "the direct relay token file {} cannot be read",
                        path.display()
                    )
                })?;
                let token = text.trim().to_owned();
                if token.is_empty() {
                    bail!("the direct relay token file {} is empty", path.display());
                }
                Some(token)
            }
            None => env_setting("NEHA_DIRECT_RELAY_TOKEN"),
        };
        let ca_sha256 = match direct_ca_sha256.as_deref() {
            Some(raw) => Some(parse_ca_sha256(raw)?),
            None => None,
        };
        let qad_port = match env_setting("NEHA_DIRECT_QAD_PORT") {
            Some(raw) => Some(
                raw.parse::<u16>()
                    .context("NEHA_DIRECT_QAD_PORT must be a UDP port number")?,
            ),
            None => None,
        };
        Some(neha_deployment::DirectOptions {
            relay_url: direct_relay.clone(),
            relay_token,
            ca_sha256,
            qad_port,
        })
    } else {
        None
    };
    let relay_setup = match relay.as_deref() {
        Some(value) => {
            if domain.is_some() || env_public_url.is_some() {
                bail!("--relay cannot be combined with --domain or NEHA_PUBLIC_URL");
            }
            if multi_space || deployment != neha_space::DeploymentMode::Local {
                bail!("--relay is only available to a Local single-Space deployment");
            }
            if std::env::var("NEHA_TRUSTED_PROXIES").is_ok_and(|value| !value.trim().is_empty()) {
                bail!(
                    "--relay cannot be combined with NEHA_TRUSTED_PROXIES: the relay forwards the \
                     visitor address itself"
                );
            }
            let relay_url = neha_relay::relay_url::parse_relay_url(value)
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            let key_path = home.root().join("host").join("relay.key");
            let identity = neha_relay::client::RelayIdentity::load_or_create(&key_path)
                .with_context(|| {
                    format!("the relay key {} cannot be loaded", key_path.display())
                })?;
            let external_origin =
                neha_relay::relay_url::relay_external_origin(&relay_url, &identity.slug)
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
            let token = match &relay_token_file {
                Some(path) => {
                    let text = std::fs::read_to_string(path).with_context(|| {
                        format!("the relay token file {} cannot be read", path.display())
                    })?;
                    let token = text.trim().to_owned();
                    if token.is_empty() {
                        bail!("the relay token file {} is empty", path.display());
                    }
                    Some(token)
                }
                None => env_setting("NEHA_RELAY_TOKEN"),
            };
            Some(crate::relay::RelayRuntime {
                relay_url,
                token,
                external_origin,
                key_path,
            })
        }
        None => None,
    };
    let bind = std::env::var("NEHA_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
    // A Local Space keeps its stable loopback origin and may gain one external
    // HTTPS origin in front of it; a Hosted deployment's public origin is the
    // one it serves.
    let requested_external = match &relay_setup {
        Some(setup) => Some(setup.external_origin.clone()),
        None => match &env_public_url {
            Some(value) => Some(value.clone()),
            None => domain.as_ref().map(|raw| format!("https://{raw}")),
        },
    };
    // Only a Local deployment with one Space accepts a second browser origin.
    // A multi-Space deployment, including a Local development one, names its
    // root domain and keeps the origin that domain publishes.
    let dual_origin = deployment == neha_space::DeploymentMode::Local && !multi_space;
    let host = if dual_origin {
        // A Local Space always serves its own stable loopback host; --domain
        // and NEHA_PUBLIC_URL add the external origin in front of it instead
        // of replacing it.
        neha_deployment::local_domain(home.root())
    } else {
        match &domain {
            Some(raw) => raw.split(':').next().unwrap_or(raw).to_owned(),
            None => match &env_public_url {
                Some(origin) => {
                    let url = reqwest::Url::parse(origin)
                        .context("NEHA_PUBLIC_URL must be one http or https origin")?;
                    url.host_str()
                        .ok_or_else(|| anyhow::anyhow!("NEHA_PUBLIC_URL has no host"))?
                        .to_owned()
                }
                None => {
                    bail!(
                        "a Hosted single-Space deployment needs --domain, NEHA_DOMAIN, or NEHA_PUBLIC_URL"
                    )
                }
            },
        }
    };
    // Choose and validate the mail transport before the listener binds: a
    // conflicting or malformed mail configuration must be reported even when
    // the requested port is already taken.
    let mailer = mailer_from_env(&host)?;
    let listener = TcpListener::bind((bind.as_str(), port))
        .await
        .context("the deployment listener cannot bind")?;
    let addr = listener.local_addr()?;
    let (origin, external_origin) =
        deployment_origins(dual_origin, requested_external, &host, addr.port());
    if deployment.is_cluster() && !multi_space {
        let url = reqwest::Url::parse(&origin)
            .context("a Cluster SingleOrigin deployment needs one public HTTPS origin")?;
        neha_deployment::validate_cluster_single_origin_origin(deployment, multi_space, &url)?;
    }
    let hosting_role = match role {
        Role::All => neha_host::Role::All,
        Role::Host => neha_host::Role::Host,
        Role::Space => neha_host::Role::Space,
        Role::Gateway => unreachable!("the Gateway role returned above"),
    };
    let config = neha_host::Config {
        root: home.root().to_path_buf(),
        storage: plan.storage.clone(),
        domain: host,
        origin: origin.clone(),
        external_origin,
        ui,
        multi_space,
        worker_config: plan.workers.supervisor().cloned(),
        mailer,
    };
    let mut running =
        neha_deployment::Hosting::start_with_plan(config, plan, listener, hosting_role)
            .await
            .context("the deployment cannot start")?;
    let running_since = Instant::now();
    println!("Neha is listening on http://{addr}");
    if let Some(options) = direct_options {
        let relay = options.relay_url.clone();
        match running.start_direct(options).await {
            Ok(slug) => {
                println!("Direct access: ready {slug}");
                if let Some(relay) = relay {
                    println!("Direct relay: {relay}");
                }
            }
            Err(error) => {
                running.shutdown().await;
                bail!("direct access cannot start: {error}");
            }
        }
    }
    if multi_space {
        match role {
            Role::All => println!(
                "Root domain: https://{} (spaces at https://<address>.{})",
                running.domain(),
                running.domain()
            ),
            Role::Host => println!("Root domain: https://{}", running.domain()),
            Role::Space => println!("Spaces: https://<address>.{}", running.domain()),
            Role::Gateway => unreachable!("the Gateway role returned above"),
        }
    } else {
        if let Some(setup) = running.setup_url() {
            println!("Setup: {setup}");
            println!(
                "State: awaiting_setup (Space /api/* returns 503 setup_required until setup completes; run `neha deployment doctor --json` to verify)"
            );
            tracing::info!(
                target: "neha::space",
                event = "deployment.awaiting_setup",
                phase = "awaiting_setup",
                "deployment is healthy and awaiting initial Owner setup; Space /api/* returns 503 setup_required until setup completes"
            );
        } else if deployment == neha_space::DeploymentMode::Local {
            println!("Pair this PC: neha computer pair");
        }
        match role {
            Role::All => {}
            Role::Host => println!("Control Plane: {origin}"),
            Role::Space => println!("Default Space: {origin}"),
            Role::Gateway => unreachable!("the Gateway role returned above"),
        }
        if dual_origin {
            println!("Local browser: {origin}");
            if let Some(external) = running.external_origin() {
                println!("Remote browser: {external}");
            }
        } else {
            println!("Open in a browser: {origin}");
        }
        println!("Files are stored in {}", running.storage());
        println!("Press Ctrl-C to stop.");
    }
    let relay_task = match relay_setup {
        Some(setup) => {
            let Some(router) = running.external_router() else {
                running.shutdown().await;
                bail!("the relay needs a Local Space with an external origin");
            };
            Some(crate::relay::spawn(router, setup))
        }
        None => None,
    };
    let exit = tokio::select! {
        result = stop.wait() => ServeExit::Stop(result),
        () = wait_for_desktop_stop(desktop_stop) => {
            ServeExit::Stop(Ok(signals::StopReason::Desktop))
        }
        fatal = running.wait_fatal() => ServeExit::Fatal(fatal),
    };
    if let Some(task) = relay_task {
        task.abort();
    }
    let reason = match exit {
        ServeExit::Stop(result) => result.context("cannot listen for a stop signal")?,
        ServeExit::Fatal(task) => {
            tracing::error!(
                target: "neha::space",
                event = "space.internal_fatal",
                task,
                uptime_s = running_since.elapsed().as_secs(),
                "a critical internal task stopped; exiting for a restart"
            );
            if tokio::time::timeout(Duration::from_secs(30), running.shutdown())
                .await
                .is_err()
            {
                tracing::warn!(
                    target: "neha::space",
                    event = "space.fatal_shutdown_timeout",
                    "the bounded cleanup after an internal failure did not finish"
                );
            }
            bail!("{task}");
        }
    };
    tracing::info!(
        target: "neha::space",
        event = "space.stop",
        reason = %reason,
        uptime_s = running_since.elapsed().as_secs(),
        "the deployment is stopping"
    );
    if matches!(
        deployment,
        neha_space::DeploymentMode::Local | neha_space::DeploymentMode::Standalone
    ) {
        // A Local Space drains for a short budget and a Hosted single-Space
        // deployment drains for one Model attempt. A user who presses Ctrl-C
        // again during that wait means "stop now": exit 130 at once instead of
        // making them wait the drain out.
        if reason == signals::StopReason::CtrlC {
            if deployment == neha_space::DeploymentMode::Local {
                tracing::info!(
                    target: "neha::space",
                    event = "space.stop.force_hint",
                    "press Ctrl-C again to stop immediately without waiting for the Local Space drain"
                );
            } else {
                tracing::info!(
                    target: "neha::space",
                    event = "space.stop.force_hint",
                    "press Ctrl-C again to stop without waiting for the drain"
                );
            }
        }
        tokio::select! {
            _ = stop.force_on_second_interrupt() => {}
            () = running.shutdown() => {}
        }
    } else {
        running.shutdown().await;
    }
    Ok(())
}

/// Parses one SHA-256 pin written as 64 hexadecimal digits.
fn parse_ca_sha256(raw: &str) -> Result<[u8; 32]> {
    let raw = raw.trim();
    if raw.len() != 64 || !raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("--direct-ca-sha256 must be 64 hexadecimal digits");
    }
    let mut pin = [0_u8; 32];
    for (index, byte) in pin.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&raw[index * 2..index * 2 + 2], 16)
            .context("--direct-ca-sha256 is not hexadecimal")?;
    }
    Ok(pin)
}

async fn run_gateway(
    port: u16,
    stop: signals::Stop,
    desktop_stop: Option<tokio::sync::oneshot::Receiver<()>>,
) -> Result<()> {
    #[cfg(feature = "postgres")]
    {
        let mut stop = stop;
        let deployment =
            neha_space::DeploymentMode::from_env_lookup(|name| std::env::var_os(name))?;
        validate_role_for_deployment(Role::Gateway, deployment)?;
        let bind = std::env::var("NEHA_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
        let listener = TcpListener::bind((bind.as_str(), port))
            .await
            .context("the Gateway listener cannot bind")?;
        let addr = listener.local_addr()?;
        let (config, database) = neha_gateway::Config::from_env_with_database()
            .context("the Gateway configuration is invalid")?;
        let mut running = neha_gateway::serve(config, database, listener)
            .await
            .context("the Gateway cannot start")?;
        println!("Neha Gateway is listening on http://{addr}");
        let exit = tokio::select! {
            result = stop.wait() => ServeExit::Stop(result),
            () = wait_for_desktop_stop(desktop_stop) => {
                ServeExit::Stop(Ok(signals::StopReason::Desktop))
            }
            fatal = running.wait_fatal() => ServeExit::Fatal(fatal),
        };
        let reason = match exit {
            ServeExit::Stop(result) => result.context("cannot listen for a stop signal")?,
            ServeExit::Fatal(task) => {
                tracing::error!(
                    target: "neha::gateway",
                    event = "gateway.internal_fatal",
                    task,
                    "a critical internal task stopped; exiting for a restart"
                );
                if tokio::time::timeout(Duration::from_secs(15), running.shutdown())
                    .await
                    .is_err()
                {
                    tracing::warn!(
                        target: "neha::gateway",
                        event = "gateway.fatal_shutdown_timeout",
                        "the bounded cleanup after an internal failure did not finish"
                    );
                }
                bail!("{task}");
            }
        };
        tracing::info!(
            target: "neha::gateway",
            event = "gateway.stop",
            reason = %reason,
            "the Gateway is stopping"
        );
        running.shutdown().await;
        Ok(())
    }
    #[cfg(not(feature = "postgres"))]
    {
        let _ = (port, stop, desktop_stop);
        bail!("--role gateway requires a build with --features postgres")
    }
}

/// Reads the optional Account email transport from the environment.
///
/// `NEHA_MAIL_URL` selects the HTTP JSON gateway with its optional
/// `NEHA_MAIL_TOKEN`; `NEHA_SMTP_URL` selects one standard SMTP relay whose
/// credentials live in the URL userinfo. A deployment may set exactly one.
fn mailer_from_env(host: &str) -> Result<Option<neha_host::Mailer>> {
    mailer_from_lookup(host, |name| std::env::var(name).ok())
}

/// Reads and validates the optional mail transport from a caller-supplied
/// environment lookup.
fn mailer_from_lookup(
    host: &str,
    mut lookup: impl FnMut(&str) -> Option<String>,
) -> Result<Option<neha_host::Mailer>> {
    let mut setting = |name: &str| {
        lookup(name)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    };
    let gateway_url = setting("NEHA_MAIL_URL");
    let smtp_url = setting("NEHA_SMTP_URL");
    let from = setting("NEHA_MAIL_FROM").unwrap_or_else(|| format!("no-reply@{host}"));
    let mailer = match (gateway_url, smtp_url) {
        (Some(_), Some(_)) => bail!("set NEHA_MAIL_URL or NEHA_SMTP_URL, not both"),
        (Some(url), None) => Some(neha_host::Mailer::http(
            url,
            setting("NEHA_MAIL_TOKEN"),
            from,
        )),
        (None, Some(url)) => {
            let relay =
                neha_host::SmtpUrl::parse(&url).map_err(|message| anyhow::anyhow!(message))?;
            Some(neha_host::Mailer::new(
                neha_host::MailTransport::Smtp(relay),
                from,
            ))
        }
        (None, None) => None,
    };
    if let Some(mailer) = &mailer {
        mailer
            .validate()
            .map_err(|message| anyhow::anyhow!(message))?;
    }
    Ok(mailer)
}

/// Reads one trimmed, non-empty environment setting.
fn env_setting(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Returns the origin a `serve` start publishes and the external origin it
/// additionally accepts.
///
/// A Local single-Space deployment keeps its stable loopback origin and may
/// add one external HTTPS origin in front of it. Every other shape publishes
/// the one origin it was given and accepts nothing else.
fn deployment_origins(
    dual_origin: bool,
    public_url: Option<String>,
    local_host: &str,
    port: u16,
) -> (String, Option<String>) {
    if dual_origin {
        (format!("http://{local_host}:{port}"), public_url)
    } else {
        (
            public_url.unwrap_or_else(|| format!("http://{local_host}:{port}")),
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use neha::deployment::DeploymentMode;
    use neha_host::Config;
    use neha_net::proxy::ProxyConfig;
    use neha_space::config::{DatabasePlan, DeploymentPlan, DeploymentPolicy, Storage, WorkerPlan};

    use super::{Role, deployment_origins, mailer_from_lookup};
    use crate::cli::{Cli, Top};
    use clap::Parser;

    /// A minimal Local plan for starting the deployment runtime without
    /// process-wide environment state.
    fn local_plan() -> DeploymentPlan {
        DeploymentPlan {
            deployment: DeploymentMode::Local,
            policy: DeploymentPolicy::resolve(
                DeploymentMode::Local,
                false,
                None,
                false,
                false,
                Some(1),
            )
            .expect("a Local policy"),
            proxy: ProxyConfig::from_env_lookup(DeploymentMode::Local, |_| None)
                .expect("the default proxy policy"),
            storage: Storage::Local,
            database: DatabasePlan::Sqlite,
            kek: None,
            workers: WorkerPlan::LocalOnly,
            containerized: false,
            passivation_idle: Duration::from_secs(300),
            gateway_url: None,
            default_local_space_name: None,
            local_push_relay_url: None,
        }
    }

    /// A Local deployment config for the runtime start checks.
    fn local_config(root: &std::path::Path, origin: String, external: Option<&str>) -> Config {
        Config {
            root: root.to_path_buf(),
            storage: Storage::Local,
            domain: neha_deployment::local_domain(root),
            origin,
            external_origin: external.map(str::to_owned),
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_non_loopback_bind_or_plain_public_origin_refuses_before_the_home_opens() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let root = directory.path();
        let domain = neha_deployment::local_domain(root);

        // A Local Space never serves a non-loopback listener.
        let listener = tokio::net::TcpListener::bind("0.0.0.0:0")
            .await
            .expect("a non-loopback listener");
        let port = listener.local_addr().expect("the listener address").port();
        let error = match neha_deployment::Hosting::start_with_plan(
            local_config(root, format!("http://{domain}:{port}"), None),
            local_plan(),
            listener,
            neha_host::Role::All,
        )
        .await
        {
            Ok(_) => panic!("a non-loopback Local listener must be refused"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("loopback development listener"),
            "unexpected refusal: {error}"
        );
        assert!(
            !root.join("host").exists(),
            "the refused start opened the Space home"
        );

        // A plain HTTP public origin cannot stand in front of a loopback
        // deployment; the TLS proxy origin must be HTTPS.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a loopback listener");
        let port = listener.local_addr().expect("the listener address").port();
        let error = match neha_deployment::Hosting::start_with_plan(
            local_config(
                root,
                format!("http://{domain}:{port}"),
                Some("http://space.example.com"),
            ),
            local_plan(),
            listener,
            neha_host::Role::All,
        )
        .await
        {
            Ok(_) => panic!("a plain HTTP public origin must be refused"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("the public URL must use https"),
            "unexpected refusal: {error}"
        );
        assert!(
            !root.join("host").exists(),
            "the refused start opened the Space home"
        );
    }

    #[test]
    fn conflicting_or_malformed_mail_transport_refuses_without_echoing_the_relay_password() {
        let lookup = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find_map(|(key, value)| (*key == name).then(|| (*value).to_owned()))
            }
        };

        // A conflicting pair is refused before anything is sent.
        let error = mailer_from_lookup(
            "space.example.com",
            lookup(&[
                ("NEHA_MAIL_URL", "https://api.resend.com/emails"),
                ("NEHA_SMTP_URL", "smtp://127.0.0.1:1025"),
            ]),
        )
        .expect_err("two mail transports are refused")
        .to_string();
        assert!(
            error.contains("set NEHA_MAIL_URL or NEHA_SMTP_URL, not both"),
            "unexpected refusal: {error}"
        );

        // A malformed SMTP scheme names the rule and never the password.
        let error = mailer_from_lookup(
            "space.example.com",
            lookup(&[(
                "NEHA_SMTP_URL",
                "https://relay-user:relay-secret@example.com",
            )]),
        )
        .expect_err("a non-SMTP scheme is refused")
        .to_string();
        assert!(
            error.contains("the SMTP URL must be an smtp or smtps URL"),
            "unexpected refusal: {error}"
        );
        assert!(
            !error.contains("relay-secret"),
            "the relay password stayed out of the error: {error}"
        );

        // An invalid From address is refused without leaking the password.
        let error = mailer_from_lookup(
            "space.example.com",
            lookup(&[
                (
                    "NEHA_SMTP_URL",
                    "smtp://relay-user:relay-secret@smtp.example.com:587",
                ),
                ("NEHA_MAIL_FROM", "not a mailbox"),
            ]),
        )
        .expect_err("an invalid From address is refused")
        .to_string();
        assert!(
            error.contains("the email From address is not valid"),
            "unexpected refusal: {error}"
        );
        assert!(
            !error.contains("relay-secret"),
            "the relay password stayed out of the error: {error}"
        );
    }

    #[test]
    fn deployment_config_lookups_refuse_bad_proxies_database_and_kek_configuration() {
        let setting = |name: &'static str, value: &'static str| {
            move |asked: &str| (asked == name).then(|| std::ffi::OsString::from(value))
        };

        // A trusted-proxy list the deployment cannot use is refused.
        let error = ProxyConfig::from_env_lookup(
            DeploymentMode::Local,
            setting("NEHA_TRUSTED_PROXIES", "not a host"),
        )
        .expect_err("an unusable proxy list is refused");
        assert!(
            error.contains("NEHA_TRUSTED_PROXIES"),
            "unexpected refusal: {error}"
        );

        // A Standalone deployment needs PostgreSQL, whether unset or SQLite.
        let error = DatabasePlan::from_env_lookup(DeploymentMode::Standalone, |_| None)
            .expect_err("a Standalone deployment without a database is refused")
            .to_string();
        assert!(
            error.contains("a Standalone deployment requires NEHA_DATABASE_URL to name PostgreSQL"),
            "unexpected refusal: {error}"
        );
        let error = DatabasePlan::from_env_lookup(
            DeploymentMode::Standalone,
            setting("NEHA_DATABASE_URL", "sqlite:///tmp/space.db"),
        )
        .expect_err("a Standalone deployment with SQLite is refused")
        .to_string();
        assert!(
            error.contains("a Standalone deployment requires PostgreSQL, not SQLite"),
            "unexpected refusal: {error}"
        );

        // An invalid Cluster KEK names its rule and never the key text.
        let error = match neha_crypto::kek::from_env_lookup(setting("NEHA_KEK", "not-a-key")) {
            Ok(_) => panic!("an invalid KEK is refused"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("NEHA_KEK must be 32 bytes"),
            "unexpected refusal: {error}"
        );
        assert!(
            !error.contains("not-a-key"),
            "the KEK text stayed out of the error: {error}"
        );
    }

    #[test]
    fn a_local_start_keeps_its_loopback_origin_and_adds_the_external_one() {
        let (origin, external) = deployment_origins(
            true,
            Some("https://pc.example.test".to_owned()),
            "neha-ab.localhost",
            7337,
        );
        assert_eq!(origin, "http://neha-ab.localhost:7337");
        assert_eq!(external.as_deref(), Some("https://pc.example.test"));

        let (origin, external) = deployment_origins(true, None, "neha-ab.localhost", 7337);
        assert_eq!(origin, "http://neha-ab.localhost:7337");
        assert!(external.is_none(), "remote access stays off by default");
    }

    #[test]
    fn a_multi_space_start_publishes_only_its_named_origin() {
        let (origin, external) = deployment_origins(
            false,
            Some("http://localhost".to_owned()),
            "localhost",
            8443,
        );
        assert_eq!(origin, "http://localhost");
        assert!(
            external.is_none(),
            "a multi-Space deployment has no second origin"
        );
    }

    #[test]
    fn a_hosted_start_publishes_only_its_public_origin() {
        let (origin, external) = deployment_origins(
            false,
            Some("https://space.example.test".to_owned()),
            "space.example.test",
            443,
        );
        assert_eq!(origin, "https://space.example.test");
        assert!(
            external.is_none(),
            "a Hosted deployment has no second origin"
        );
    }

    #[test]
    fn connect_qr_parses_with_and_without_watch() {
        let cli = Cli::try_parse_from(["neha", "connect-qr"]).unwrap();
        let Top::ConnectQr(command) = cli.command else {
            panic!("connect-qr parsed");
        };
        assert!(!command.watch);
        let cli = Cli::try_parse_from(["neha", "connect-qr", "--watch"]).unwrap();
        let Top::ConnectQr(command) = cli.command else {
            panic!("connect-qr --watch parsed");
        };
        assert!(command.watch);
    }

    #[test]
    fn the_role_flag_defaults_to_all_and_accepts_each_component() {
        let cli = Cli::try_parse_from(["neha", "serve"]).unwrap();
        let Top::Serve(serve) = cli.command else {
            panic!("serve parsed");
        };
        assert_eq!(serve.role, Role::All);
        assert!(!serve.multi_space);
        assert!(serve.relay.is_none());
        assert!(serve.relay_token_file.is_none());
        let cli = Cli::try_parse_from([
            "neha",
            "serve",
            "--relay",
            "https://relay.example.com",
            "--relay-token-file",
            "/tmp/relay-token",
        ])
        .unwrap();
        let Top::Serve(serve) = cli.command else {
            panic!("serve parsed");
        };
        assert_eq!(serve.relay.as_deref(), Some("https://relay.example.com"));
        assert_eq!(
            serve.relay_token_file,
            Some(std::path::PathBuf::from("/tmp/relay-token"))
        );
        assert!(Cli::try_parse_from(["neha", "serve", "--relay-token", "secret"]).is_err());
        assert!(Cli::try_parse_from(["neha", "serve", "--single-origin"]).is_err());
        for (name, expected) in [
            ("all", Role::All),
            ("host", Role::Host),
            ("space", Role::Space),
            ("gateway", Role::Gateway),
        ] {
            let cli = Cli::try_parse_from(["neha", "serve", "--role", name]).unwrap();
            let Top::Serve(serve) = cli.command else {
                panic!("serve parsed");
            };
            assert_eq!(serve.role, expected);
        }
        assert!(Cli::try_parse_from(["neha", "serve", "--role", "proxy"]).is_err());

        for deployment in [
            neha_space::DeploymentMode::Local,
            neha_space::DeploymentMode::Standalone,
        ] {
            assert!(super::validate_role_for_deployment(Role::All, deployment).is_ok());
            for split_role in [Role::Host, Role::Space, Role::Gateway] {
                assert!(super::validate_role_for_deployment(split_role, deployment).is_err());
            }
        }
        for role in [Role::All, Role::Host, Role::Space, Role::Gateway] {
            assert!(
                super::validate_role_for_deployment(role, neha_space::DeploymentMode::Cluster)
                    .is_ok()
            );
        }
    }

    #[test]
    fn ui_directory_resolution_follows_explicit_and_installed_precedence() {
        let root = tempfile::tempdir().expect("tempdir");
        let write_ui = |path: &std::path::Path| {
            std::fs::create_dir_all(path).expect("create ui dir");
            std::fs::write(path.join("index.html"), "<!doctype html>").expect("write index.html");
        };

        let cwd = root.path().join("checkout");
        let prefix = root.path().join("prefix");
        let exe = prefix.join("bin/neha");
        let prefix_ui = prefix.join("share/neha/ui");
        let sibling_ui = prefix.join("bin/ui");
        let checkout_ui = cwd.join("ui/dist");
        let env_ui = root.path().join("env-ui");
        let cli_ui = root.path().join("cli-ui");

        // Nothing built or installed -> API-only mode.
        assert_eq!(
            super::resolve_ui_dir(None, None, Some(&cwd), Some(&exe)).unwrap(),
            None
        );

        // Installed Unix prefix layout (<prefix>/bin/neha -> <prefix>/share/neha/ui).
        write_ui(&prefix_ui);
        assert_eq!(
            super::resolve_ui_dir(None, None, Some(&cwd), Some(&exe)).unwrap(),
            Some(prefix_ui.clone())
        );

        // Portable archive layout (<exe_dir>/ui) beats prefix layout.
        write_ui(&sibling_ui);
        assert_eq!(
            super::resolve_ui_dir(None, None, Some(&cwd), Some(&exe)).unwrap(),
            Some(sibling_ui.clone())
        );

        // Checkout ui/dist beats executable-relative paths; an empty dir without
        // index.html is skipped rather than shadowing an installed UI.
        std::fs::create_dir_all(&checkout_ui).expect("empty checkout ui/dist");
        assert_eq!(
            super::resolve_ui_dir(None, None, Some(&cwd), Some(&exe)).unwrap(),
            Some(sibling_ui)
        );
        write_ui(&checkout_ui);
        assert_eq!(
            super::resolve_ui_dir(None, None, Some(&cwd), Some(&exe)).unwrap(),
            Some(checkout_ui.clone())
        );

        // NEHA_UI_DIR beats auto-discovery, and --ui beats NEHA_UI_DIR.
        write_ui(&env_ui);
        write_ui(&cli_ui);
        assert_eq!(
            super::resolve_ui_dir(
                None,
                Some(env_ui.as_os_str().to_os_string()),
                Some(&cwd),
                Some(&exe),
            )
            .unwrap(),
            Some(env_ui.clone())
        );
        assert_eq!(
            super::resolve_ui_dir(
                Some(cli_ui.clone()),
                Some(env_ui.as_os_str().to_os_string()),
                Some(&cwd),
                Some(&exe),
            )
            .unwrap(),
            Some(cli_ui)
        );

        // Empty NEHA_UI_DIR is treated as unset and falls through to auto-discovery.
        assert_eq!(
            super::resolve_ui_dir(
                None,
                Some(std::ffi::OsString::new()),
                Some(&cwd),
                Some(&exe),
            )
            .unwrap(),
            Some(checkout_ui)
        );

        // Explicit --ui or NEHA_UI_DIR without index.html fails fast.
        let missing = root.path().join("missing");
        assert!(
            super::resolve_ui_dir(Some(missing.clone()), None, Some(&cwd), Some(&exe))
                .unwrap_err()
                .to_string()
                .contains("has no index.html")
        );
        assert!(
            super::resolve_ui_dir(
                None,
                Some(missing.as_os_str().to_os_string()),
                Some(&cwd),
                Some(&exe),
            )
            .unwrap_err()
            .to_string()
            .contains("has no index.html")
        );
    }
}
