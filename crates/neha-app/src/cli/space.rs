//! The `neha serve` command and the Space lifecycle it runs.

use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use clap::{Args, ValueEnum};
use neha_space::Home;
use tokio::net::TcpListener;

use super::pairing_hint;
use crate::{diag, signals};

#[derive(Args)]
pub(super) struct Serve {
    /// The Cluster component this process runs; all keeps the existing behavior.
    #[arg(long, value_enum, default_value_t = Role::All)]
    pub(super) role: Role,
    /// The loopback port; 0 picks a free one.
    #[arg(long, default_value_t = 7337)]
    port: u16,
    /// The browser client directory; defaults to NEHA_UI_DIR or ui/dist.
    #[arg(long)]
    ui: Option<std::path::PathBuf>,
    /// The public domain users reach through a TLS proxy, such as
    /// neha.example.com; defaults to NEHA_DOMAIN. Use NEHA_PUBLIC_URL for
    /// a full https origin.
    #[arg(long)]
    domain: Option<String>,
    /// Host many Spaces from this deployment: the root domain signs in and
    /// each Space answers on its own subdomain.
    #[arg(long)]
    multi_space: bool,
    /// Run the unified single-Space deployment runtime (transitional; becomes
    /// the default in the next deployment PR).
    #[arg(long)]
    single_origin: bool,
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

pub(super) async fn run(command: Serve) -> Result<()> {
    let Serve {
        port,
        ui,
        domain,
        multi_space,
        single_origin,
        role,
    } = command;
    // Register before the home opens or the listener binds: a service manager
    // that reads readiness and stops at once must still reach this handler.
    let mut stop = signals::Stop::install().context("cannot listen for a stop signal")?;
    if role == Role::Gateway {
        return run_gateway(port, stop).await;
    }
    // The local `stdio` sandbox must deny this machine's Computer credentials
    // even though they live outside the Space home. The Computer module owns
    // the resolution, so `neha-space` never depends on `neha-app`.
    let private_roots = match crate::computer::credential_private_roots() {
        Ok(roots) => roots,
        Err(error) => {
            tracing::warn!(
                target: "neha::space",
                event = "space.start.private_roots",
                error = %error,
                "the Computer credential directories could not be resolved for the stdio fence"
            );
            Vec::new()
        }
    };
    let ui = ui
        .or_else(|| std::env::var_os("NEHA_UI_DIR").map(std::path::PathBuf::from))
        .or_else(|| Some(std::path::PathBuf::from("ui/dist")).filter(|path| path.is_dir()));
    if let Some(path) = &ui
        && !path.join("index.html").is_file()
    {
        report_before_home("ui", "ui", "the browser client has no index.html");
        bail!("the browser client at {} has no index.html", path.display());
    }
    let domain = match domain.or_else(|| std::env::var("NEHA_DOMAIN").ok()) {
        Some(value) => {
            let value = value.trim().to_owned();
            if value.is_empty() {
                report_before_home("config", "public_url", "the public domain is empty");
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
        report_before_home("config", "public_url", "the public domain is not a host");
        bail!("--domain takes a host[:port], not a URL or path");
    }
    let public_url = match &domain {
        Some(domain) => Some(format!("https://{domain}")),
        None => match std::env::var("NEHA_PUBLIC_URL") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(error) => bail!("NEHA_PUBLIC_URL is not usable: {error}"),
        },
    };
    let single_origin =
        single_origin || std::env::var("NEHA_SINGLE_ORIGIN").is_ok_and(|value| value == "1");
    let requested_multi_space = multi_space
        || std::env::var("NEHA_MULTI_SPACE").is_ok_and(|value| value == "1")
        || matches!(role, Role::Host | Role::Space);
    if single_origin
        && (multi_space || std::env::var("NEHA_MULTI_SPACE").is_ok_and(|value| value == "1"))
    {
        bail!("--single-origin and --multi-space cannot be used together");
    }
    let multi_space = requested_multi_space;
    if multi_space && !single_origin {
        let Some(domain) = domain.clone() else {
            bail!("a multi-Space deployment needs --domain or NEHA_DOMAIN");
        };
        let home = Home::resolve_from_env()
            .context("NEHA_HOME is not set; set it to the deployment's data directory")?;
        let deployment = neha_space::DeploymentMode::from_env()?;
        let storage = neha_space::config::deployment_storage(home.root())?;
        neha_space::validate_startup_config_with_resources(
            deployment,
            Some(&storage),
            role != Role::Host,
        )
        .context("the multi-Space configuration is invalid")?;
        let root = home.root().to_path_buf();
        let bind = std::env::var("NEHA_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
        let listener = TcpListener::bind((bind.as_str(), port))
            .await
            .context("the multi-Space listener cannot bind")?;
        let addr = listener.local_addr()?;
        let origin = match std::env::var("NEHA_PUBLIC_URL") {
            Ok(value) => value,
            Err(std::env::VarError::NotPresent) => public_url
                .clone()
                .unwrap_or_else(|| format!("https://{domain}")),
            Err(error) => bail!("NEHA_PUBLIC_URL is not usable: {error}"),
        };
        let host = domain.split(':').next().unwrap_or(&domain).to_owned();
        let mailer = mailer_from_env(&host);
        let hosting_role = match role {
            Role::All => neha_space::hosting::Role::All,
            Role::Host => neha_space::hosting::Role::Host,
            Role::Space => neha_space::hosting::Role::Space,
            Role::Gateway => unreachable!("the Gateway role returned above"),
        };
        let running = neha_space::hosting::Hosting::start_with_role_and_private_roots(
            neha_space::hosting::Config {
                root,
                storage,
                domain: host,
                origin,
                ui,
                multi_space: true,
                worker_config: neha_space::workers::WorkerConfig::from_env(),
                mailer,
            },
            listener,
            hosting_role,
            private_roots.clone(),
        )
        .await
        .context("the multi-Space deployment cannot start")?;
        println!("Neha is listening on http://{addr}");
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
        let reason = stop
            .wait()
            .await
            .context("cannot listen for a stop signal")?;
        tracing::info!(
            target: "neha::space",
            event = "space.stop",
            reason = %reason,
            "the multi-Space deployment is stopping"
        );
        running.shutdown().await;
        return Ok(());
    }
    if single_origin {
        let home = Home::resolve_from_env()
            .context("NEHA_HOME is not set; set it to the deployment's data directory")?;
        let deployment = neha_space::DeploymentMode::from_env()?;
        let storage = neha_space::config::deployment_storage(home.root())?;
        neha_space::validate_startup_config_with_resources(
            deployment,
            Some(&storage),
            role != Role::Host,
        )
        .context("the single-Space configuration is invalid")?;
        let bind = std::env::var("NEHA_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
        let listener = TcpListener::bind((bind.as_str(), port))
            .await
            .context("the single-Space listener cannot bind")?;
        let addr = listener.local_addr()?;
        let public_url = match std::env::var("NEHA_PUBLIC_URL") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => public_url,
            Err(error) => bail!("NEHA_PUBLIC_URL is not usable: {error}"),
        };
        let domain = match domain {
            Some(domain) => domain.split(':').next().unwrap_or(&domain).to_owned(),
            None => match &public_url {
                Some(origin) => {
                    let url = reqwest::Url::parse(origin)
                        .context("NEHA_PUBLIC_URL must be one http or https origin")?;
                    url.host_str()
                        .ok_or_else(|| anyhow::anyhow!("NEHA_PUBLIC_URL has no host"))?
                        .to_owned()
                }
                None if deployment == neha_space::DeploymentMode::Local => {
                    neha_space::hosting::local_domain(home.root())
                }
                None => {
                    bail!(
                        "a Hosted single-Space deployment needs --domain, NEHA_DOMAIN, or NEHA_PUBLIC_URL"
                    )
                }
            },
        };
        let origin = public_url.unwrap_or_else(|| {
            if deployment == neha_space::DeploymentMode::Local
                && std::env::var("NEHA_DOMAIN").is_err()
            {
                format!("http://{domain}:{}", addr.port())
            } else {
                format!("https://{domain}")
            }
        });
        if deployment.is_cluster() {
            let url = reqwest::Url::parse(&origin)
                .context("a Cluster SingleOrigin deployment needs one public HTTPS origin")?;
            if url.scheme() != "https" || url.host_str().is_none() {
                bail!("a Cluster SingleOrigin deployment needs a public domain and HTTPS");
            }
        }
        let mailer = mailer_from_env(&domain);
        let hosting_role = match role {
            Role::All => neha_space::hosting::Role::All,
            Role::Host => neha_space::hosting::Role::Host,
            Role::Space => neha_space::hosting::Role::Space,
            Role::Gateway => unreachable!("the Gateway role returned above"),
        };
        let running = neha_space::hosting::Hosting::start_with_role_and_private_roots(
            neha_space::hosting::Config {
                root: home.root().to_path_buf(),
                storage,
                domain,
                origin: origin.clone(),
                ui,
                multi_space: false,
                worker_config: neha_space::workers::WorkerConfig::from_env(),
                mailer,
            },
            listener,
            hosting_role,
            private_roots.clone(),
        )
        .await
        .context("the single-Space deployment cannot start")?;
        let running_since = Instant::now();
        println!("Neha is listening on http://{addr}");
        if let Some(setup) = running.setup_url() {
            println!("Setup: {setup}");
        }
        match role {
            Role::All => {}
            Role::Host => println!("Control Plane: {origin}"),
            Role::Space => println!("Default Space: {origin}"),
            Role::Gateway => unreachable!("the Gateway role returned above"),
        }
        println!("Open in a browser: {origin}");
        println!("Files are stored in {}", running.storage());
        println!("Press Ctrl-C to stop.");
        let reason = stop
            .wait()
            .await
            .context("cannot listen for a stop signal")?;
        tracing::info!(
            target: "neha::space",
            event = "space.stop",
            reason = %reason,
            uptime_s = running_since.elapsed().as_secs(),
            "the single-Space deployment is stopping"
        );
        running.shutdown().await;
        return Ok(());
    }
    // Locate the home without preparing it, then validate the pure deployment
    // configuration before binding a listener or opening a database.
    let home = match Home::resolve_from_env() {
        Ok(home) => home,
        Err(error) => {
            let (error_kind, message) = diag::home_failure(&error);
            tracing::error!(
                target: "neha::space",
                event = "space.start.failed",
                phase = "home",
                error_kind,
                error_message = message.as_str(),
                "the Space could not start"
            );
            return Err(error)
                .context("NEHA_HOME is not set; set it to the directory that holds this Space");
        }
    };
    let config = match neha_space::Config::load(&home) {
        Ok(config) => config,
        Err(error) => {
            let error = neha_space::ServerError::Config(error);
            let (phase, error_kind, message) = diag::startup_failure(&error);
            report_start_failure(&home, phase, error_kind, &message);
            return Err(error).context("the Space cannot start");
        }
    };
    let deployment = neha_space::DeploymentMode::from_env()?;
    neha_space::validate_startup_config(deployment, Some(&config.storage))
        .context("the Space configuration is invalid")?;
    // Validate the origin, proxy list, and listener before opening the home.
    // The bound listener is the one this start uses.
    let startup = match neha_space::prepare_start(port, public_url).await {
        Ok(startup) => startup,
        Err(error) => {
            let (phase, error_kind, message) = diag::startup_failure(&error);
            tracing::error!(
                target: "neha::space",
                event = "space.start.failed",
                phase,
                error_kind,
                error_message = message.as_str(),
                "the Space could not start"
            );
            return Err(error).context("the Space cannot start");
        }
    };
    let startup = startup.with_private_roots(private_roots);
    let has_ui = ui.is_some();
    let failure_home = home.clone();
    let running = match neha_space::start_with_ui_prepared(home, ui, startup).await {
        Ok(running) => running,
        Err(error) => {
            let (phase, error_kind, message) = diag::startup_failure(&error);
            // A busy home belongs to the Space already serving it: the refusal
            // is logged, but no report is written into that Space's home.
            if matches!(
                &error,
                neha_space::ServerError::HomeLock(neha_space::HomeLockError::Busy)
            ) {
                tracing::error!(
                    target: "neha::space",
                    event = "space.start.failed",
                    phase,
                    error_kind,
                    error_message = message.as_str(),
                    "the Space could not start"
                );
            } else {
                report_start_failure(&failure_home, phase, error_kind, &message);
            }
            return Err(error).context("the Space cannot start");
        }
    };
    let running_since = Instant::now();
    let public = running.public_url();
    let cli_server = public.clone().unwrap_or_else(|| running.url());

    println!("Neha is listening on {}", running.url());
    if let Some(public) = &public {
        println!("Public: {public}");
    }
    if let Some(invite) = &running.invite {
        println!("Invite: {invite}");
        if has_ui {
            if let Some(browser) = running.browser_invite() {
                println!("Open in a browser: {browser}");
            }
            println!("Or join from the CLI: neha join '{invite}' --name <your name>");
        } else {
            println!("Join with: neha join '{invite}' --name <your name>");
            println!("Build ui/ with `pnpm --dir ui build` to use the browser client.");
        }
    } else if has_ui {
        println!("Open {} in a browser.", running.browser_url());
        println!("Sign in from the CLI with: neha login --name <name> --server {cli_server}");
    } else {
        println!("Sign in with: neha login --name <name> --server {cli_server}");
        println!("Build ui/ with `pnpm --dir ui build` to use the browser client.");
    }
    println!("Files are stored in {}", running.storage());
    if let Some(hint) = pairing_hint(running.local_ticket.as_deref()) {
        println!("{hint}");
    }
    println!("Press Ctrl-C to stop.");

    tokio::select! {
        reason = stop.wait() => {
            let reason = reason.context("cannot listen for a stop signal")?;
            tracing::info!(
                target: "neha::space",
                event = "space.stop",
                reason = %reason,
                uptime_s = running_since.elapsed().as_secs(),
                "the Space is stopping"
            );
        }
        _ = running.wait_closed() => {
            tracing::info!(
                target: "neha::space",
                event = "space.stop",
                reason = "runtime_closed",
                uptime_s = running_since.elapsed().as_secs(),
                "the Space is stopping"
            );
        }
    }
    running.shutdown().await;

    Ok(())
}

async fn run_gateway(port: u16, stop: signals::Stop) -> Result<()> {
    #[cfg(feature = "gateway")]
    {
        let mut stop = stop;
        let deployment = neha_space::DeploymentMode::from_env()?;
        if !deployment.is_cluster() {
            bail!("--role gateway requires NEHA_DEPLOYMENT_MODE=cluster");
        }
        let bind = std::env::var("NEHA_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
        let listener = TcpListener::bind((bind.as_str(), port))
            .await
            .context("the Gateway listener cannot bind")?;
        let addr = listener.local_addr()?;
        let config =
            neha_gateway::Config::from_env().context("the Gateway configuration is invalid")?;
        let running = neha_gateway::serve(config, listener)
            .await
            .context("the Gateway cannot start")?;
        println!("Neha Gateway is listening on http://{addr}");
        let reason = stop
            .wait()
            .await
            .context("cannot listen for a stop signal")?;
        tracing::info!(
            target: "neha::gateway",
            event = "gateway.stop",
            reason = %reason,
            "the Gateway is stopping"
        );
        running.shutdown().await;
        Ok(())
    }
    #[cfg(not(feature = "gateway"))]
    {
        let _ = (port, stop);
        bail!("--role gateway requires a build with --features gateway or --features postgres")
    }
}

/// Reads the optional Account email gateway from the environment.
fn mailer_from_env(host: &str) -> Option<neha_space::hosting::Mailer> {
    std::env::var("NEHA_MAIL_URL")
        .ok()
        .map(|url| url.trim().to_owned())
        .filter(|url| !url.is_empty())
        .map(|url| neha_space::hosting::Mailer {
            url,
            token: std::env::var("NEHA_MAIL_TOKEN")
                .ok()
                .map(|token| token.trim().to_owned())
                .filter(|token| !token.is_empty()),
            from: std::env::var("NEHA_MAIL_FROM")
                .ok()
                .map(|from| from.trim().to_owned())
                .filter(|from| !from.is_empty())
                .unwrap_or_else(|| format!("no-reply@{host}")),
        })
}

/// Records a failed start that may happen before the prepared start opens the
/// home. When the home is usable the private report is written; otherwise the
/// event alone carries the typed summary.
fn report_before_home(phase: &str, error_kind: &str, message: &str) {
    match Home::resolve_from_env() {
        Ok(home) => report_start_failure(&home, phase, error_kind, message),
        Err(error) => {
            let (_, home_message) = diag::home_failure(&error);
            tracing::error!(
                target: "neha::space",
                event = "space.start.failed",
                phase,
                error_kind,
                error_message = home_message.as_str(),
                "the Space could not start"
            );
        }
    }
}

/// Records a failed start in the log and leaves a private report under the home.
///
/// The message is a typed summary, never a raw error display: a configuration
/// or remote error can quote a value, a path, or a response. The caller's own
/// exit message keeps the original text.
fn report_start_failure(home: &Home, phase: &str, error_kind: &str, message: &str) {
    match diag::write_startup_failure(home.root(), phase, error_kind, message) {
        Ok(path) => tracing::error!(
            target: "neha::space",
            event = "space.start.failed",
            phase,
            error_kind,
            error_message = message,
            file = path.display().to_string().as_str(),
            "the Space could not start; a private report was saved"
        ),
        Err(write) => tracing::error!(
            target: "neha::space",
            event = "space.start.failed",
            phase,
            error_kind,
            error_message = message,
            write_error = neha_space::diagnostics::scrub_error(&write.to_string()).as_str(),
            "the Space could not start; the report could not be saved"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::Role;
    use crate::cli::{Cli, Top};
    use clap::Parser;

    #[test]
    fn the_role_flag_defaults_to_all_and_accepts_each_component() {
        let cli = Cli::try_parse_from(["neha", "serve"]).unwrap();
        let Top::Serve(serve) = cli.command else {
            panic!("serve parsed");
        };
        assert_eq!(serve.role, Role::All);
        assert!(!serve.single_origin);
        let cli = Cli::try_parse_from(["neha", "serve", "--single-origin"]).unwrap();
        let Top::Serve(serve) = cli.command else {
            panic!("serve parsed");
        };
        assert!(serve.single_origin);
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
    }
}
