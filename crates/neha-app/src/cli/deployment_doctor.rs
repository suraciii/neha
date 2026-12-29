//! Machine-readable deployment health diagnostics and one-time Setup URL
//! retrieval (`neha deployment doctor` and `neha deployment setup-url`).
//!
//! `doctor` never prints secrets or tokens. It reports one lifecycle `phase`,
//! concrete probe results, and ordered `next_actions` with explicit `actor`
//! ownership (`agent` vs `human`) so operators and automation know whether to
//! fix a fault or hand the Setup URL to the user.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use neha_host_api::endpoints as host_api;
use neha_space_api::endpoints as space_api;
use reqwest::header::{CONTENT_SECURITY_POLICY, HOST};
use serde::{Deserialize, Serialize};
use url::Url;

use super::deployment::{offline_root, postgres_url};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Unhealthy,
    AwaitingSetup,
    Ready,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Actor {
    Agent,
    Human,
}

#[derive(Debug, Serialize)]
struct TopologySummary {
    deployment_mode: Option<String>,
    address_mode: Option<String>,
    ux_mode: Option<String>,
    domain: Option<String>,
    local_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_url: Option<String>,
}

#[derive(Debug, Serialize)]
struct DoctorCheck {
    name: &'static str,
    status: CheckStatus,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix_hint: Option<String>,
}

#[derive(Debug, Serialize)]
struct NextAction {
    actor: Actor,
    action: String,
    stop_and_handoff: bool,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
}

#[derive(Debug, Serialize)]
struct DoctorReport {
    phase: Phase,
    healthy: bool,
    initialized: Option<bool>,
    topology: TopologySummary,
    checks: Vec<DoctorCheck>,
    next_actions: Vec<NextAction>,
}

#[derive(Debug, Serialize)]
struct SetupUrlReport {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    setup_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HostConfigProbe {
    initialized: bool,
    #[serde(default)]
    deployment_mode: Option<String>,
    #[serde(default)]
    address_mode: Option<String>,
    #[serde(default)]
    ux_mode: Option<String>,
    #[serde(default)]
    domain: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SetupRequiredPayload {
    #[serde(default)]
    error: Option<String>,
}

pub(super) async fn doctor(
    data: Option<&Path>,
    local_url: Option<&str>,
    public_url: Option<&str>,
    json: bool,
) -> Result<()> {
    let local_base = normalize_http_base(
        local_url
            .map(str::to_owned)
            .unwrap_or_else(default_local_url)
            .as_str(),
        "--local-url",
    )?;
    let public_base = match public_url {
        Some(raw) => Some(normalize_http_base(raw, "--public-url")?),
        None => None,
    };
    let configured_public_url = env_trimmed("NEHA_PUBLIC_URL").or_else(|| {
        env_trimmed("NEHA_DOMAIN").map(|domain| format!("https://{}", domain.trim_end_matches('/')))
    });
    let host_header = configured_host_header(&local_base, public_base.as_deref(), data);

    let local_client = reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("cannot create local HTTP client for deployment doctor")?;
    let public_client = reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("cannot create public HTTP client for deployment doctor")?;

    let mut checks = Vec::new();

    // 1. Local /healthz and /readyz probes.
    let local_health = probe_health_pair(&local_client, &local_base, host_header.as_deref()).await;
    checks.push(local_health);

    // 2. Local /api/host/config probe.
    let (host_config_check, host_config) =
        probe_host_config(&local_client, &local_base, host_header.as_deref()).await;
    checks.push(host_config_check);

    // 3. Space API probe in SingleOrigin mode.
    if let Some(cfg) = host_config.as_ref()
        && cfg.address_mode.as_deref() == Some("single_origin")
    {
        checks.push(
            probe_single_origin_space_api(
                &local_client,
                &local_base,
                host_header.as_deref(),
                cfg.initialized,
                "space_api",
            )
            .await,
        );
    }

    // 4. Local setup token presence check while awaiting setup.
    if let Some(cfg) = host_config.as_ref()
        && !cfg.initialized
        && let Some(root) = data
    {
        checks.push(check_setup_token_file(
            root,
            cfg.address_mode.as_deref() == Some("subdomain"),
        ));
    }

    // 5. Supervisor health probe when configured.
    if let Some(supervisor_url) = env_trimmed("NEHA_WORKER_SUPERVISOR_URL") {
        checks.push(probe_supervisor(&local_client, &supervisor_url).await);
    }

    // 6. Reverse proxy trust configuration check for hosted/HTTPS deployments.
    let deployment_mode = host_config
        .as_ref()
        .and_then(|cfg| cfg.deployment_mode.clone())
        .or_else(|| env_trimmed("NEHA_DEPLOYMENT_MODE"));
    let expects_https_proxy = public_base
        .as_deref()
        .or(configured_public_url.as_deref())
        .is_some_and(|url| url.starts_with("https://"))
        || matches!(deployment_mode.as_deref(), Some("standalone" | "cluster"));
    if expects_https_proxy {
        checks.push(check_proxy_config());
    }

    // 7. Optional end-to-end public URL probe (through reverse proxy / load balancer).
    if let Some(public) = public_base.as_deref() {
        checks.push(probe_public_endpoint(&public_client, public, host_config.as_ref()).await);
    }

    let has_fail = checks.iter().any(|check| check.status == CheckStatus::Fail);
    let initialized = host_config.as_ref().map(|cfg| cfg.initialized);
    let phase = if has_fail {
        Phase::Unhealthy
    } else if initialized == Some(false) {
        Phase::AwaitingSetup
    } else {
        Phase::Ready
    };
    let healthy = phase != Phase::Unhealthy;

    let next_actions = build_next_actions(
        phase,
        &checks,
        public_base.is_some(),
        configured_public_url.as_deref(),
    );

    let report = DoctorReport {
        phase,
        healthy,
        initialized,
        topology: TopologySummary {
            deployment_mode,
            address_mode: host_config
                .as_ref()
                .and_then(|cfg| cfg.address_mode.clone()),
            ux_mode: host_config.as_ref().and_then(|cfg| cfg.ux_mode.clone()),
            domain: host_config
                .as_ref()
                .and_then(|cfg| cfg.domain.clone())
                .or_else(|| env_trimmed("NEHA_DOMAIN")),
            local_url: local_base,
            public_url: public_base.or(configured_public_url),
        },
        checks,
        next_actions,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_doctor_text(&report);
    }

    if !report.healthy {
        bail!("deployment doctor reported unhealthy checks");
    }
    Ok(())
}

pub(super) async fn setup_url(
    data: Option<&Path>,
    origin_override: Option<&str>,
    rotate: bool,
    json: bool,
) -> Result<()> {
    let root = resolve_data_root(data)?;
    // Match `neha serve` (`cli/space.rs`): only `NEHA_MULTI_SPACE=1` enables
    // multi-Space mode.
    let multi_space = std::env::var("NEHA_MULTI_SPACE").is_ok_and(|value| value == "1");
    let kind = if multi_space {
        neha_host::SetupTokenKind::MultiSpace
    } else {
        neha_host::SetupTokenKind::SingleOrigin
    };
    let explicit = (!rotate)
        .then(|| env_trimmed("NEHA_OPERATOR_TOKEN"))
        .flatten();

    let state = resolve_setup_token_any(&root, kind, explicit.as_deref(), rotate).await?;
    let mut active_elsewhere = false;
    let report = match state {
        neha_host::SetupTokenState::AlreadyInitialized => SetupUrlReport {
            status: "already_initialized",
            mode: Some(if multi_space {
                "multi_space"
            } else {
                "single_origin"
            }),
            setup_url: None,
            rotated: None,
            message: Some("Initial Owner setup is already complete.".to_owned()),
        },
        neha_host::SetupTokenState::Active { token, rotated } => {
            let origin = resolve_setup_origin(origin_override, &root)?;
            SetupUrlReport {
                status: "awaiting_setup",
                mode: Some(if multi_space {
                    "multi_space"
                } else {
                    "single_origin"
                }),
                setup_url: Some(format!("{origin}/setup#{token}")),
                rotated: Some(rotated),
                message: None,
            }
        }
        neha_host::SetupTokenState::ActiveElsewhere => {
            active_elsewhere = true;
            SetupUrlReport {
                status: "active_elsewhere",
                mode: Some(if multi_space {
                    "multi_space"
                } else {
                    "single_origin"
                }),
                setup_url: None,
                rotated: Some(false),
                message: Some(format!(
                    "An active setup token already exists in the Host database, but host/{} is not present on this host. Run `neha deployment setup-url` on the host/pod holding that file, set NEHA_OPERATOR_TOKEN, or pass `--rotate` to replace it.",
                    kind.file_name()
                )),
            }
        }
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if let Some(url) = report.setup_url {
        println!("{url}");
    } else if let Some(message) = report.message {
        println!("{message}");
    }
    if active_elsewhere {
        bail!("active setup token is held on another host; pass --rotate to replace it");
    }
    Ok(())
}

async fn resolve_setup_token_any(
    root: &Path,
    kind: neha_host::SetupTokenKind,
    explicit_token: Option<&str>,
    rotate: bool,
) -> Result<neha_host::SetupTokenState> {
    let database_url = postgres_url()?;
    #[cfg(feature = "postgres")]
    if let Some(url) = database_url.as_deref() {
        return neha_host::resolve_setup_token_postgres(url, root, kind, explicit_token, rotate)
            .await
            .context("cannot resolve the active setup token from PostgreSQL");
    }
    #[cfg(not(feature = "postgres"))]
    let _ = database_url;
    neha_host::resolve_setup_token(root, kind, explicit_token, rotate)
        .await
        .context("cannot resolve the active setup token")
}

async fn probe_health_pair(
    client: &reqwest::Client,
    base: &str,
    host_header: Option<&str>,
) -> DoctorCheck {
    let healthz = get_with_host(client, &format!("{base}/healthz"), host_header).await;
    let readyz = get_with_host(client, &format!("{base}/readyz"), host_header).await;
    match (healthz, readyz) {
        (Ok(h), Ok(r)) if h.status().is_success() && r.status().is_success() => DoctorCheck {
            name: "local_health",
            status: CheckStatus::Ok,
            detail: format!(
                "/healthz ({}) and /readyz ({}) are healthy",
                h.status().as_u16(),
                r.status().as_u16()
            ),
            fix_hint: None,
        },
        (Ok(h), Ok(r)) => DoctorCheck {
            name: "local_health",
            status: CheckStatus::Fail,
            detail: format!(
                "/healthz returned {} and /readyz returned {}",
                h.status().as_u16(),
                r.status().as_u16()
            ),
            fix_hint: Some(
                "Inspect the Space process logs and confirm it is running and not shutting down."
                    .to_owned(),
            ),
        },
        (Err(error), _) | (_, Err(error)) => DoctorCheck {
            name: "local_health",
            status: CheckStatus::Fail,
            detail: format!("cannot reach {base}: {error}"),
            fix_hint: Some(
                "Start the Neha service (or pass --local-url with the listener address) and check startup logs."
                    .to_owned(),
            ),
        },
    }
}

async fn probe_host_config(
    client: &reqwest::Client,
    base: &str,
    host_header: Option<&str>,
) -> (DoctorCheck, Option<HostConfigProbe>) {
    let url = format!("{base}{}", host_api::CONFIG);
    let response = match get_with_host(client, &url, host_header).await {
        Ok(response) => response,
        Err(error) => {
            return (
                DoctorCheck {
                    name: "host_config",
                    status: CheckStatus::Fail,
                    detail: format!("cannot reach /api/host/config: {error}"),
                    fix_hint: Some(
                        "Ensure the Space listener is reachable and serving the Control Plane."
                            .to_owned(),
                    ),
                },
                None,
            );
        }
    };
    let status = response.status();
    if !status.is_success() {
        return (
            DoctorCheck {
                name: "host_config",
                status: CheckStatus::Fail,
                detail: format!("/api/host/config returned HTTP {}", status.as_u16()),
                fix_hint: Some(
                    "Check NEHA_DOMAIN and reverse-proxy Host forwarding so /api/host/config resolves to the Control Plane."
                        .to_owned(),
                ),
            },
            None,
        );
    }
    let probe: HostConfigProbe = match response.json().await {
        Ok(value) => value,
        Err(error) => {
            return (
                DoctorCheck {
                    name: "host_config",
                    status: CheckStatus::Fail,
                    detail: format!("/api/host/config returned invalid JSON: {error}"),
                    fix_hint: Some(
                        "Verify the URL points to a current Neha server rather than another service."
                            .to_owned(),
                    ),
                },
                None,
            );
        }
    };
    let detail = format!(
        "initialized={}, mode={}, address_mode={}",
        probe.initialized,
        probe.deployment_mode.as_deref().unwrap_or("unknown"),
        probe.address_mode.as_deref().unwrap_or("unknown")
    );
    (
        DoctorCheck {
            name: "host_config",
            status: CheckStatus::Ok,
            detail,
            fix_hint: None,
        },
        Some(probe),
    )
}

async fn probe_single_origin_space_api(
    client: &reqwest::Client,
    base: &str,
    host_header: Option<&str>,
    initialized: bool,
    name: &'static str,
) -> DoctorCheck {
    let url = format!("{base}{}", space_api::SPACE_BOOTSTRAP);
    let response = match get_with_host(client, &url, host_header).await {
        Ok(response) => response,
        Err(error) => {
            return DoctorCheck {
                name,
                status: CheckStatus::Fail,
                detail: format!("cannot reach /api/space/bootstrap: {error}"),
                fix_hint: Some("Verify the Space listener is running and reachable.".to_owned()),
            };
        }
    };
    let status = response.status();
    if !initialized {
        let body: Option<SetupRequiredPayload> = response.json().await.ok();
        let error_code = body.as_ref().and_then(|value| value.error.as_deref());
        if status == reqwest::StatusCode::SERVICE_UNAVAILABLE
            && error_code == Some("setup_required")
        {
            return DoctorCheck {
                name,
                status: CheckStatus::Ok,
                detail:
                    "Space /api/* returned expected 503 setup_required before initial Owner setup"
                        .to_owned(),
                fix_hint: None,
            };
        }
        return DoctorCheck {
            name,
            status: CheckStatus::Fail,
            detail: format!(
                "expected 503 setup_required from /api/space/bootstrap before setup, got HTTP {}",
                status.as_u16()
            ),
            fix_hint: Some(
                "Verify requests reach Neha rather than an upstream proxy error page.".to_owned(),
            ),
        };
    }

    if status.is_success() {
        DoctorCheck {
            name,
            status: CheckStatus::Ok,
            detail: format!("/api/space/bootstrap returned HTTP {}", status.as_u16()),
            fix_hint: None,
        }
    } else {
        DoctorCheck {
            name,
            status: CheckStatus::Fail,
            detail: format!(
                "/api/space/bootstrap returned HTTP {} after setup",
                status.as_u16()
            ),
            fix_hint: Some("Check Space logs for database, storage, or routing errors.".to_owned()),
        }
    }
}

fn check_setup_token_file(root: &Path, multi_space: bool) -> DoctorCheck {
    let file_name = if multi_space {
        neha_host::types::OPERATOR_TOKEN_FILE
    } else {
        neha_host::types::SETUP_TOKEN_FILE
    };
    let path = root.join("host").join(file_name);
    let present = fs::read_to_string(&path)
        .ok()
        .is_some_and(|content| !content.trim().is_empty());
    if present {
        DoctorCheck {
            name: "setup_token",
            status: CheckStatus::Ok,
            detail: format!(
                "active setup token file host/{file_name} is present (run `neha deployment setup-url` to read the Setup URL)"
            ),
            fix_hint: None,
        }
    } else {
        DoctorCheck {
            name: "setup_token",
            status: CheckStatus::Warn,
            detail: format!("host/{file_name} is not present on disk"),
            fix_hint: Some(
                "Run `neha deployment setup-url` to mint or retrieve the active Setup URL."
                    .to_owned(),
            ),
        }
    }
}

async fn probe_supervisor(client: &reqwest::Client, supervisor_url: &str) -> DoctorCheck {
    let base = supervisor_url.trim_end_matches('/');
    let url = format!("{base}/healthz");
    match client.get(&url).send().await {
        Ok(response) if response.status().is_success() => DoctorCheck {
            name: "supervisor",
            status: CheckStatus::Ok,
            detail: format!("Supervisor /healthz returned HTTP {}", response.status().as_u16()),
            fix_hint: None,
        },
        Ok(response) => DoctorCheck {
            name: "supervisor",
            status: CheckStatus::Fail,
            detail: format!("Supervisor /healthz returned HTTP {}", response.status().as_u16()),
            fix_hint: Some(
                "Inspect the supervisor service logs and verify NEHA_WORKER_SUPERVISOR_URL."
                    .to_owned(),
            ),
        },
        Err(error) => DoctorCheck {
            name: "supervisor",
            status: CheckStatus::Fail,
            detail: format!("cannot reach Supervisor at {base}: {error}"),
            fix_hint: Some(
                "Start the supervisor service and confirm it shares the internal network with the Space."
                    .to_owned(),
            ),
        },
    }
}

fn check_proxy_config() -> DoctorCheck {
    match env_trimmed("NEHA_TRUSTED_PROXIES") {
        Some(_) => DoctorCheck {
            name: "proxy_config",
            status: CheckStatus::Ok,
            detail: "NEHA_TRUSTED_PROXIES is configured".to_owned(),
            fix_hint: None,
        },
        None => DoctorCheck {
            name: "proxy_config",
            status: CheckStatus::Warn,
            detail: "NEHA_TRUSTED_PROXIES is empty on a hosted or HTTPS deployment".to_owned(),
            fix_hint: Some(
                "Set NEHA_TRUSTED_PROXIES to your reverse proxy IP/CIDR or service name so forwarded client IPs and X-Forwarded-Proto are trusted."
                    .to_owned(),
            ),
        },
    }
}

async fn probe_public_endpoint(
    client: &reqwest::Client,
    public_base: &str,
    local_config: Option<&HostConfigProbe>,
) -> DoctorCheck {
    let Ok(parsed) = Url::parse(public_base) else {
        return DoctorCheck {
            name: "public_endpoint",
            status: CheckStatus::Fail,
            detail: format!("invalid --public-url: {public_base}"),
            fix_hint: Some("Pass a valid http:// or https:// URL to --public-url.".to_owned()),
        };
    };

    for probe_path in ["/healthz", "/readyz"] {
        match client
            .get(format!("{public_base}{probe_path}"))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {}
            Ok(resp) => {
                return DoctorCheck {
                    name: "public_endpoint",
                    status: CheckStatus::Fail,
                    detail: format!(
                        "{public_base}{probe_path} returned HTTP {}",
                        resp.status().as_u16()
                    ),
                    fix_hint: Some(
                        "Check DNS, reverse proxy routing, and upstream listener reachability."
                            .to_owned(),
                    ),
                };
            }
            Err(error) => {
                return DoctorCheck {
                    name: "public_endpoint",
                    status: CheckStatus::Fail,
                    detail: format!("cannot reach {public_base}{probe_path}: {error}"),
                    fix_hint: Some(
                        "Verify DNS, TLS certificates, firewall rules, and reverse proxy reachability."
                            .to_owned(),
                    ),
                };
            }
        }
    }

    let public_config = match client
        .get(format!("{public_base}{}", host_api::CONFIG))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => match resp.json::<HostConfigProbe>().await {
            Ok(config) => config,
            Err(error) => {
                return DoctorCheck {
                    name: "public_endpoint",
                    status: CheckStatus::Fail,
                    detail: format!("{public_base}/api/host/config returned invalid JSON: {error}"),
                    fix_hint: Some(
                        "Verify the reverse proxy routes /api/* to the Neha Space service."
                            .to_owned(),
                    ),
                };
            }
        },
        Ok(resp) => {
            return DoctorCheck {
                name: "public_endpoint",
                status: CheckStatus::Fail,
                detail: format!(
                    "{public_base}/api/host/config returned HTTP {}",
                    resp.status().as_u16()
                ),
                fix_hint: Some(
                    "Forward the original Host header and X-Forwarded-Proto: https from your reverse proxy."
                        .to_owned(),
                ),
            };
        }
        Err(error) => {
            return DoctorCheck {
                name: "public_endpoint",
                status: CheckStatus::Fail,
                detail: format!("cannot reach {public_base}/api/host/config: {error}"),
                fix_hint: Some("Check reverse proxy routing for /api/host/config.".to_owned()),
            };
        }
    };

    let public_initialized = public_config.initialized;
    if let Some(local) = local_config
        && local.initialized != public_initialized
    {
        return DoctorCheck {
            name: "public_endpoint",
            status: CheckStatus::Fail,
            detail: format!(
                "{public_base} reported initialized={public_initialized}, but local instance reported initialized={}",
                local.initialized
            ),
            fix_hint: Some(
                "Confirm the public domain routes to this Neha instance and not another host."
                    .to_owned(),
            ),
        };
    }

    let address_mode = public_config
        .address_mode
        .as_deref()
        .or_else(|| local_config.and_then(|cfg| cfg.address_mode.as_deref()));
    let web_probe_path = public_web_probe_path(address_mode);
    let web_probe_url = format!("{public_base}{web_probe_path}");

    let root_resp = match client.get(&web_probe_url).send().await {
        Ok(resp) => resp,
        Err(error) => {
            return DoctorCheck {
                name: "public_endpoint",
                status: CheckStatus::Fail,
                detail: format!("cannot reach {web_probe_url}: {error}"),
                fix_hint: Some(format!(
                    "Verify reverse proxy routing for `{web_probe_path}`."
                )),
            };
        }
    };
    if !root_resp.status().is_success() {
        return DoctorCheck {
            name: "public_endpoint",
            status: CheckStatus::Fail,
            detail: format!(
                "{web_probe_url} returned HTTP {}",
                root_resp.status().as_u16()
            ),
            fix_hint: Some(format!(
                "Check reverse proxy routing and TLS configuration for `{web_probe_path}`."
            )),
        };
    }
    let csp = root_resp
        .headers()
        .get(CONTENT_SECURITY_POLICY)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = root_resp.text().await.unwrap_or_default();
    if !body.contains("<title>Neha") {
        return DoctorCheck {
            name: "public_endpoint",
            status: CheckStatus::Fail,
            detail: format!("{web_probe_url} did not serve the Neha web client"),
            fix_hint: Some(
                "Verify the reverse proxy targets the Neha Space service rather than another application."
                    .to_owned(),
            ),
        };
    }

    if let Err((detail, fix_hint)) =
        validate_public_csp(&parsed, public_base, address_mode, csp.as_deref())
    {
        return DoctorCheck {
            name: "public_endpoint",
            status: CheckStatus::Fail,
            detail,
            fix_hint: Some(fix_hint),
        };
    }

    if address_mode == Some("single_origin") {
        let api_check = probe_single_origin_space_api(
            client,
            public_base,
            None,
            public_initialized,
            "public_endpoint",
        )
        .await;
        if api_check.status == CheckStatus::Fail {
            return DoctorCheck {
                name: "public_endpoint",
                status: CheckStatus::Fail,
                detail: format!("{public_base}: {}", api_check.detail),
                fix_hint: Some(
                    "Verify the reverse proxy or load balancer forwards `/api/*` directly to Neha without replacing 503 responses."
                        .to_owned(),
                ),
            };
        }
    }

    DoctorCheck {
        name: "public_endpoint",
        status: CheckStatus::Ok,
        detail: format!(
            "{public_base} passed health, host config, web client, and API routing probes"
        ),
        fix_hint: None,
    }
}

fn build_next_actions(
    phase: Phase,
    checks: &[DoctorCheck],
    checked_public: bool,
    configured_public_url: Option<&str>,
) -> Vec<NextAction> {
    let mut actions = Vec::new();
    for check in checks {
        if matches!(check.status, CheckStatus::Fail | CheckStatus::Warn) {
            let message = check
                .fix_hint
                .clone()
                .unwrap_or_else(|| check.detail.clone());
            actions.push(NextAction {
                actor: Actor::Agent,
                action: format!("fix_{}", check.name),
                stop_and_handoff: false,
                message,
                command: (check.name == "setup_token")
                    .then(|| "neha deployment setup-url".to_owned()),
            });
        }
    }

    match phase {
        Phase::Unhealthy => {}
        Phase::AwaitingSetup => {
            if !checked_public
                && let Some(url) = configured_public_url
                && url.starts_with("https://")
            {
                actions.push(NextAction {
                    actor: Actor::Agent,
                    action: "verify_public_endpoint".to_owned(),
                    stop_and_handoff: false,
                    message:
                        "Verify the public HTTPS reverse-proxy or load-balancer path before handing off Setup."
                            .to_owned(),
                    command: Some(format!("neha deployment doctor --json --public-url {url}")),
                });
            }
            actions.push(NextAction {
                actor: Actor::Human,
                action: "complete_initial_setup".to_owned(),
                stop_and_handoff: true,
                message: "Deployment is healthy and waiting for initial Owner setup. Space /api/* returning 503 setup_required is expected until setup completes. Retrieve the Setup URL and hand it to the user.".to_owned(),
                command: Some("neha deployment setup-url".to_owned()),
            });
        }
        Phase::Ready => {
            if !checked_public
                && let Some(url) = configured_public_url
                && url.starts_with("https://")
            {
                actions.push(NextAction {
                    actor: Actor::Agent,
                    action: "verify_public_endpoint".to_owned(),
                    stop_and_handoff: false,
                    message:
                        "Verify the public HTTPS reverse-proxy or load-balancer path end to end."
                            .to_owned(),
                    command: Some(format!("neha deployment doctor --json --public-url {url}")),
                });
            }
        }
    }

    actions
}

fn print_doctor_text(report: &DoctorReport) {
    let phase = match report.phase {
        Phase::Unhealthy => "unhealthy",
        Phase::AwaitingSetup => "awaiting_setup",
        Phase::Ready => "ready",
    };
    println!("Phase: {phase} (healthy={})", report.healthy);
    for check in &report.checks {
        let label = match check.status {
            CheckStatus::Ok => "ok",
            CheckStatus::Warn => "warn",
            CheckStatus::Fail => "fail",
        };
        println!("  [{label}] {}: {}", check.name, check.detail);
    }
    if !report.next_actions.is_empty() {
        println!("Next actions:");
        for action in &report.next_actions {
            let actor = match action.actor {
                Actor::Agent => "agent",
                Actor::Human => "human",
            };
            println!("  - ({actor}) {}", action.message);
            if let Some(command) = action.command.as_deref() {
                println!("    command: {command}");
            }
        }
    }
}

async fn get_with_host(
    client: &reqwest::Client,
    url: &str,
    host_header: Option<&str>,
) -> std::result::Result<reqwest::Response, reqwest::Error> {
    let mut request = client.get(url);
    if let Some(host) = host_header {
        request = request.header(HOST, host);
    }
    request.send().await
}

fn public_web_probe_path(address_mode: Option<&str>) -> &'static str {
    if address_mode == Some("subdomain") {
        "/console"
    } else {
        "/"
    }
}

fn validate_public_csp(
    parsed: &Url,
    public_base: &str,
    address_mode: Option<&str>,
    csp: Option<&str>,
) -> std::result::Result<(), (String, String)> {
    if parsed.scheme() != "https" {
        return Ok(());
    }
    if address_mode == Some("subdomain") {
        // Multi-Space root serves the Console shell at `/console` whose static
        // CSP uses `connect-src 'self'` rather than a root `wss://<host>` entry.
        if !csp.is_some_and(|header| header.contains("connect-src 'self'")) {
            return Err((
                format!("{public_base}/console CSP is missing expected Console directives"),
                "Verify the reverse proxy targets the Neha Control Plane and does not strip security headers.".to_owned(),
            ));
        }
        return Ok(());
    }
    if let Some(host) = parsed.host_str() {
        let expected_ws = match parsed.port() {
            Some(port) => format!("wss://{host}:{port}"),
            None => format!("wss://{host}"),
        };
        if !csp.is_some_and(|header| header.contains(&expected_ws)) {
            return Err((
                format!(
                    "{public_base}/ CSP does not include {expected_ws} (check X-Forwarded-Proto and NEHA_TRUSTED_PROXIES)"
                ),
                "Set `X-Forwarded-Proto: https` on your reverse proxy and include the proxy IP/CIDR in NEHA_TRUSTED_PROXIES.".to_owned(),
            ));
        }
    }
    Ok(())
}

fn configured_host_header(
    local_base: &str,
    public_base: Option<&str>,
    data: Option<&Path>,
) -> Option<String> {
    if let Some(domain) = env_trimmed("NEHA_DOMAIN") {
        return normalize_authority(&domain);
    }
    if let Some(authority) = public_base.and_then(normalize_authority) {
        return Some(authority);
    }
    let parsed_local = Url::parse(local_base).ok()?;
    let is_loopback_ip = matches!(
        parsed_local.host(),
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_))
    );
    if is_loopback_ip && let Some(root) = data {
        let local_host = neha_deployment::local_domain(root);
        return Some(match parsed_local.port() {
            Some(port) => format!("{local_host}:{port}"),
            None => local_host,
        });
    }
    None
}

fn normalize_authority(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = Url::parse(&candidate).ok()?;
    let host = parsed.host_str()?;
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

fn default_local_url() -> String {
    let port = env_trimmed("NEHA_PORT")
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(7337);
    format!("http://127.0.0.1:{port}")
}

fn normalize_http_base(raw: &str, flag: &str) -> Result<String> {
    let parsed = Url::parse(raw.trim()).with_context(|| format!("invalid URL for {flag}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        bail!("{flag} must be an http:// or https:// URL");
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

fn resolve_data_root(data: Option<&Path>) -> Result<PathBuf> {
    offline_root(data)
}

fn resolve_setup_origin(origin_override: Option<&str>, data: &Path) -> Result<String> {
    if let Some(raw) = origin_override {
        return normalize_http_base(raw, "--origin");
    }
    if let Some(raw) = env_trimmed("NEHA_PUBLIC_URL") {
        return normalize_http_base(&raw, "NEHA_PUBLIC_URL");
    }
    if let Some(domain) = env_trimmed("NEHA_DOMAIN") {
        let domain = domain.trim_end_matches('/');
        if domain.starts_with("http://") || domain.starts_with("https://") {
            return normalize_http_base(domain, "NEHA_DOMAIN");
        }
        return normalize_http_base(&format!("https://{domain}"), "NEHA_DOMAIN");
    }
    let port = env_trimmed("NEHA_PORT")
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(7337);
    Ok(format!(
        "http://{}:{port}",
        neha_deployment::local_domain(data)
    ))
}

fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_public_csp_handles_single_origin_and_multi_space_https() {
        let single_url = Url::parse("https://neha.example.com").unwrap();
        assert!(
            validate_public_csp(
                &single_url,
                "https://neha.example.com",
                Some("single_origin"),
                Some("default-src 'self'; connect-src 'self' wss://neha.example.com"),
            )
            .is_ok()
        );
        assert!(
            validate_public_csp(
                &single_url,
                "https://neha.example.com",
                Some("single_origin"),
                Some("default-src 'self'; connect-src 'self' ws://neha.example.com"),
            )
            .is_err()
        );

        // Multi-Space Console root serves static `connect-src 'self'` without root `wss://`.
        assert!(
            validate_public_csp(
                &single_url,
                "https://neha.example.com",
                Some("subdomain"),
                Some("default-src 'self'; connect-src 'self'"),
            )
            .is_ok()
        );
        assert!(
            validate_public_csp(
                &single_url,
                "https://neha.example.com",
                Some("subdomain"),
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn normalize_authority_preserves_custom_ports_and_strips_scheme() {
        assert_eq!(
            normalize_authority("https://neha.example.com:8443/"),
            Some("neha.example.com:8443".to_owned())
        );
        assert_eq!(
            normalize_authority("neha.example.com"),
            Some("neha.example.com".to_owned())
        );
    }

    #[test]
    fn public_web_probe_path_uses_console_for_subdomain_deployments() {
        assert_eq!(public_web_probe_path(Some("subdomain")), "/console");
        assert_eq!(public_web_probe_path(Some("single_origin")), "/");
        assert_eq!(public_web_probe_path(None), "/");
    }

    #[tokio::test]
    async fn probe_public_endpoint_probes_console_on_subdomain_deployments() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let response = match path {
                    "/healthz" | "/readyz" => {
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                            .to_owned()
                    }
                    "/api/host/config" => {
                        let body = r#"{"initialized":true,"address_mode":"subdomain","deployment_mode":"cluster"}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    "/console" => {
                        let body = "<!doctype html><title>Neha Console</title>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: default-src 'self'; connect-src 'self'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    }
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_owned(),
                };
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });

        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let base = format!("http://{addr}");
        let check = probe_public_endpoint(&client, &base, None).await;
        server.await.unwrap();
        assert_eq!(check.status, CheckStatus::Ok, "{}", check.detail);
    }
}
