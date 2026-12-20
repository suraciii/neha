mod schema_rollout;
mod servers;
mod support;

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::id::Id;
use neha::record::{
    Author, ComputerSharing, EventDraft, EventKind, InFlightMode, RunFinished, StandingSchedule,
    StandingTrigger, StandingWorkAdded, StandingWorkFired,
};
use neha::seq::Seq;
use neha::surface::{CommandCall, ComputerUpdate, MessageSend};
use neha::time::Timestamp;

/// Take-over must complete within the 15-second lease window, one second of
/// Cluster polling, and a margin for activation and scheduler jitter on a
/// shared CI runner (the first hosted run measured 15.6 s and 16.1 s).
const RTO_GATE: Duration = Duration::from_secs(18);
use neha_deployment::test_support::postgres as pg_test;
use reqwest::Url;
use serde_json::json;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnection, PgPool};
use tempfile::TempDir;
use uuid::Uuid;

use self::servers::{ModelServer, SupervisorServer};
use self::support::{
    CommandClient, Process, cli, cli_stdout, evidence_tail, process_log, selected_credential,
};

const BINARY: &str = env!("CARGO_BIN_EXE_neha");
const PASSWORD: &str = "correct horse battery staple";
const GATEWAY_SECRET: &[u8] = b"chaos-gateway-secret";
const KEK: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const HOST_KEY: &str = "2222222222222222222222222222222222222222222222222222222222222222";

struct Cluster {
    root: TempDir,
    admin: PgPool,
    token: String,
    space_id: Id,
    chat_id: Id,
    computer_id: Id,
    space_url: String,
    _gateway_forwarder: LoopbackForwarder,
    _gateway: Process,
    _host: Process,
    _model: ModelServer,
    _supervisor: SupervisorServer,
    spaces: Vec<Process>,
    space_env: Vec<(String, String)>,
    next_process: usize,
    _worker: Process,
    workspace: PathBuf,
    s3_endpoint: String,
    standing: Vec<(Id, Timestamp)>,
}

#[derive(Debug)]
struct FirstStepTiming {
    round: usize,
    phase: &'static str,
    started_wall: Timestamp,
    started: Instant,
    since_previous_kill_ms: Option<u128>,
    supervisor_token_ms: Option<i128>,
    replacement_ready_ms: Option<u128>,
    worker_online_ms: Option<u128>,
    computer_online_ms: Option<u128>,
    first_command_ms: Option<u128>,
    first_command_done_ms: Option<u128>,
    model_request_ms: Option<i128>,
    model_response_ms: Option<i128>,
    approval_pending_ms: Option<u128>,
    approval_approved_ms: Option<u128>,
    action_finished_ms: Option<u128>,
    run_reply_ms: Option<u128>,
    step1_log_ms: Option<u128>,
    first_step_ms: Option<u128>,
    status: &'static str,
}

impl FirstStepTiming {
    fn new(round: usize, phase: &'static str, previous_kill_at: Option<Instant>) -> Self {
        Self {
            round,
            phase,
            started_wall: Timestamp::now(),
            started: Instant::now(),
            since_previous_kill_ms: previous_kill_at.map(|at| at.elapsed().as_millis()),
            supervisor_token_ms: None,
            replacement_ready_ms: None,
            worker_online_ms: None,
            computer_online_ms: None,
            first_command_ms: None,
            first_command_done_ms: None,
            model_request_ms: None,
            model_response_ms: None,
            approval_pending_ms: None,
            approval_approved_ms: None,
            action_finished_ms: None,
            run_reply_ms: None,
            step1_log_ms: None,
            first_step_ms: None,
            status: "running",
        }
    }

    fn elapsed_ms(&self) -> u128 {
        self.started.elapsed().as_millis()
    }

    fn capture_supervisor(&mut self, cluster: &Cluster) {
        self.supervisor_token_ms = cluster
            ._supervisor
            .worker_created_at(&cluster.computer_id.to_string())
            .map(|created| {
                (i128::from(created.as_microseconds())
                    - i128::from(self.started_wall.as_microseconds()))
                    / 1_000
            });
    }

    fn capture_model(&mut self, cluster: &Cluster, marker: &str) {
        self.model_request_ms = cluster._model.first_request(marker).map(|request| {
            (i128::from(request.as_microseconds())
                - i128::from(self.started_wall.as_microseconds()))
                / 1_000
        });
        self.model_response_ms = cluster._model.first_response(marker).map(|response| {
            (i128::from(response.as_microseconds())
                - i128::from(self.started_wall.as_microseconds()))
                / 1_000
        });
    }

    fn print(&self) {
        println!("first_step,{self}");
    }
}

impl fmt::Display for FirstStepTiming {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{},phase={},since_prev_kill_ms={},supervisor_token_ms={},replacement_ready_ms={},worker_online_ms={},computer_online_ms={},first_command_ms={},first_command_done_ms={},model_request_ms={},model_response_ms={},approval_pending_ms={},approval_approved_ms={},action_finished_ms={},run_reply_ms={},step1_log_ms={},first_step_ms={},status={}",
            self.round,
            self.phase,
            optional_u128(self.since_previous_kill_ms),
            optional_i128(self.supervisor_token_ms),
            optional_u128(self.replacement_ready_ms),
            optional_u128(self.worker_online_ms),
            optional_u128(self.computer_online_ms),
            optional_u128(self.first_command_ms),
            optional_u128(self.first_command_done_ms),
            optional_i128(self.model_request_ms),
            optional_i128(self.model_response_ms),
            optional_u128(self.approval_pending_ms),
            optional_u128(self.approval_approved_ms),
            optional_u128(self.action_finished_ms),
            optional_u128(self.run_reply_ms),
            optional_u128(self.step1_log_ms),
            optional_u128(self.first_step_ms),
            self.status,
        )
    }
}

#[derive(Debug)]
struct TakeoverTiming {
    round: usize,
    killed_wall: Timestamp,
    heartbeat_age: Option<Duration>,
    last_heartbeat: Option<Timestamp>,
    lease_expiry: Option<Timestamp>,
    next_due: Option<Timestamp>,
    owner_changed: Option<Duration>,
    first_command: Option<Duration>,
    gateway_cold: Option<Duration>,
    space_wake: Option<Duration>,
    worker_retries: Vec<u64>,
    worker_attempt_ms: Vec<u128>,
}

impl TakeoverTiming {
    fn new(round: usize, killed_wall: Timestamp) -> Self {
        Self {
            round,
            killed_wall,
            heartbeat_age: None,
            last_heartbeat: None,
            lease_expiry: None,
            next_due: None,
            owner_changed: None,
            first_command: None,
            gateway_cold: None,
            space_wake: None,
            worker_retries: Vec::new(),
            worker_attempt_ms: Vec::new(),
        }
    }

    async fn capture_lease(&mut self, cluster: &Cluster) -> Result<()> {
        let row: Option<(Option<i64>, Option<i64>, Option<i64>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT (EXTRACT(EPOCH FROM n.last_heartbeat) * 1000000)::BIGINT, \
             (EXTRACT(EPOCH FROM n.last_heartbeat + interval '{CLUSTER_LEASE_TTL_SECS} seconds') * 1000000)::BIGINT, \
             w.next_due_at \
             FROM space_leases l JOIN cluster_nodes n ON n.pod_id = l.owner_pod_id \
             LEFT JOIN space_next_wakeups w ON w.space_id = l.space_id \
             WHERE l.space_id = $1",
            )))
        .bind(cluster.space_id.as_uuid())
        .fetch_optional(&cluster.admin)
        .await?;
        if let Some((heartbeat, expiry, next_due)) = row {
            self.last_heartbeat = heartbeat.and_then(Timestamp::from_microseconds);
            self.lease_expiry = expiry.and_then(Timestamp::from_microseconds);
            self.next_due = next_due.and_then(Timestamp::from_microseconds);
        }
        Ok(())
    }

    fn observe_logs(&mut self, cluster: &Cluster) {
        let space = cluster.space_id.to_string();
        self.gateway_cold = event_offset(
            &cluster._gateway.log(),
            "gateway.wake.cold",
            Some(&space),
            self.killed_wall,
        );
        self.space_wake = cluster
            .spaces
            .iter()
            .filter_map(|process| {
                event_offset(
                    &process.log(),
                    "cluster.wake.received",
                    Some(&space),
                    self.killed_wall,
                )
            })
            .min();
        self.worker_retries = event_numbers(
            &cluster._worker.log(),
            "computer.connect.failed",
            "retry_ms",
            self.killed_wall,
        );
        self.worker_attempt_ms = event_offsets(
            &cluster._worker.log(),
            "computer.connect.failed",
            self.killed_wall,
        )
        .into_iter()
        .map(|duration| duration.as_millis())
        .collect();
    }

    fn print(&self) {
        println!(
            "timing,{},kill_us={},heartbeat_us={},lease_expiry_us={},next_due_us={},owner_changed_ms={},gateway_cold_ms={},space_wake_ms={},first_command_ms={},worker_retries={:?},worker_attempt_ms={:?}",
            self.round,
            self.killed_wall.as_microseconds(),
            optional_micros(self.last_heartbeat),
            optional_micros(self.lease_expiry),
            optional_micros(self.next_due),
            optional_millis(self.owner_changed),
            optional_millis(self.gateway_cold),
            optional_millis(self.space_wake),
            optional_millis(self.first_command),
            self.worker_retries,
            self.worker_attempt_ms,
        );
    }
}

impl Cluster {
    async fn start() -> Result<Self> {
        let base_url = std::env::var("NEHA_TEST_DATABASE_URL")
            .context("NEHA_TEST_DATABASE_URL is required for the chaos suite")?;
        let root = tempfile::tempdir()?;
        ensure_gateway_role(&base_url).await?;
        let (_runtime, schema) = pg_test::test_pool(&base_url).await?;
        let admin = pg_test::test_admin_pool(&base_url, &schema).await?;
        let runtime_url = database_url(&base_url, &schema, "neha_runtime", "neha_runtime");
        let gateway_database_url = database_url(&base_url, &schema, "neha_gateway", "neha_gateway");
        let s3_endpoint = std::env::var("NEHA_TEST_S3_ENDPOINT")
            .unwrap_or_else(|_| "http://127.0.0.1:8333".to_owned());
        let model = ModelServer::start().await?;
        let supervisor = SupervisorServer::start().await?;
        let host_home = root.path().join("host");
        support::write_cluster_config(&host_home, &s3_endpoint)?;
        let (gateway_port, gateway_listeners) = bind_loopback_listeners().await;
        let host_env = cluster_env(
            &host_home,
            &runtime_url,
            &format!("http://127.0.0.1:{gateway_port}"),
            &supervisor.url(),
        );
        let mut host_env = host_env;
        set_env(
            &mut host_env,
            "NEHA_PUBLIC_URL",
            format!("http://localhost:{gateway_port}"),
        );
        let host = Process::start(
            Path::new(BINARY),
            "host",
            &host_env,
            process_log(root.path(), "host", 0),
        )?;
        let operator_token = wait_for_operator_token(&host_home)
            .await
            .map_err(|error| anyhow::anyhow!("{error:#}\n{}", host.log()))?;
        let mut gateway_env = vec![
            ("NEHA_BIND".to_owned(), "127.0.0.1".to_owned()),
            ("NEHA_DEPLOYMENT_MODE".to_owned(), "cluster".to_owned()),
            ("NEHA_DOMAIN".to_owned(), "localhost".to_owned()),
            (
                "NEHA_GATEWAY_ROOT_UPSTREAMS".to_owned(),
                format!("http://{}", host.addr),
            ),
            (
                "NEHA_GATEWAY_SECRET".to_owned(),
                String::from_utf8_lossy(GATEWAY_SECRET).into_owned(),
            ),
            (
                "NEHA_GATEWAY_TRUSTED_PROXIES".to_owned(),
                "127.0.0.1/32".to_owned(),
            ),
            ("NEHA_DATABASE_URL".to_owned(), gateway_database_url.clone()),
            ("NEHA_PG_GATEWAY_ROLE".to_owned(), "neha_gateway".to_owned()),
        ];
        if let Ok(refresh_ms) = std::env::var("NEHA_CHAOS_GATEWAY_REFRESH_MS") {
            set_env(&mut gateway_env, "NEHA_GATEWAY_REFRESH_MS", refresh_ms);
        }
        let gateway = Process::start(
            Path::new(BINARY),
            "gateway",
            &gateway_env,
            process_log(root.path(), "gateway", 0),
        )?;
        let gateway_forwarder = LoopbackForwarder::start(gateway_listeners, gateway.addr);
        let gateway_url = format!("http://localhost:{gateway_port}");
        setup_operator(gateway_port, &operator_token).await?;
        let space_env = cluster_env(
            &root.path().join("space-0"),
            &runtime_url,
            &format!("http://{}", gateway.addr),
            &supervisor.url(),
        );
        let mut space_env = space_env;
        set_env(
            &mut space_env,
            "NEHA_PUBLIC_URL",
            format!("http://localhost:{gateway_port}"),
        );
        let mut spaces = Vec::new();
        for index in 0..3 {
            let home = root.path().join(format!("space-{index}"));
            support::write_cluster_config(&home, &s3_endpoint)?;
            let mut env = space_env.clone();
            set_env(&mut env, "NEHA_HOME", home.to_string_lossy().into_owned());
            spaces.push(Process::start(
                Path::new(BINARY),
                "space",
                &env,
                process_log(root.path(), "space", index),
            )?);
        }

        let credential = root.path().join("credential.json");
        let cli_env = [("NEHA_PROVIDER_KEY".to_owned(), "test-key".to_owned())];
        let login = cli(
            Path::new(BINARY),
            &credential,
            PASSWORD,
            &[
                "login",
                "--name",
                "owner@example.com",
                "--url",
                &gateway_url,
            ],
            &cli_env,
        )?;
        cli_stdout(&login).context("host login")?;
        let create = cli(
            Path::new(BINARY),
            &credential,
            PASSWORD,
            &["space", "create", "Home", "--address", "home"],
            &cli_env,
        )?;
        cli_stdout(&create).map_err(|error| {
            std::thread::sleep(Duration::from_millis(200));
            anyhow::anyhow!(
                "space create: {error:#}\nHOST LOG:\n{}\nSPACE LOG:\n{}",
                host.log(),
                spaces[0].log()
            )
        })?;
        let use_space = cli(
            Path::new(BINARY),
            &credential,
            PASSWORD,
            &["space", "use", "home"],
            &cli_env,
        )?;
        cli_stdout(&use_space).context("space use")?;
        let saved = selected_credential(&credential)?;
        let token = saved["token"].as_str().context("saved token")?.to_owned();
        let space_id = saved["space_id"]
            .as_str()
            .context("saved Space id")?
            .parse()?;
        let owner_id = saved["account"]["id"]
            .as_str()
            .context("saved Account id")?
            .parse()?;
        let space_url = saved["url"].as_str().context("saved URL")?.to_owned();
        let client = CommandClient::gateway(&space_url, token.clone());

        let provider = cli(
            Path::new(BINARY),
            &credential,
            PASSWORD,
            &[
                "provider",
                "add",
                "--base-url",
                &model.url,
                "--model",
                "smoke-model",
            ],
            &cli_env,
        )?;
        cli_stdout(&provider).context("provider add")?;
        let computer = cli(
            Path::new(BINARY),
            &credential,
            PASSWORD,
            &["computer", "create", "--name", "Worker", "--shared"],
            &cli_env,
        )?;
        let computer_output = cli_stdout(&computer).context("computer create")?;
        let computer_id = parse_prefixed_id(&computer_output, "Created Computer ")?;
        let (worker_token, _) = wait_for_worker(&supervisor, &computer_id.to_string()).await?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace)?;
        let worker_env = vec![
            (
                "NEHA_WORKER_SPACE_URL".to_owned(),
                format!("http://home.localhost:{gateway_port}"),
            ),
            ("NEHA_WORKER_COMPUTER".to_owned(), computer_id.to_string()),
            ("NEHA_WORKER_TOKEN".to_owned(), worker_token),
            (
                "NEHA_WORKER_WORKSPACE".to_owned(),
                workspace.to_string_lossy().into_owned(),
            ),
            (
                "NEHA_WORKER_HOST".to_owned(),
                format!("home.localhost:{gateway_port}"),
            ),
            ("NEHA_LOG".to_owned(), "info".to_owned()),
        ];
        let worker = Process::start_command(
            Path::new(BINARY),
            &["computer", "worker"],
            &worker_env,
            process_log(root.path(), "worker", 0),
        )?;
        wait_for_computer_online(&client, computer_id).await?;

        let bot = cli(
            Path::new(BINARY),
            &credential,
            PASSWORD,
            &[
                "bot",
                "create",
                "Scout",
                "--computer",
                &computer_id.to_string(),
            ],
            &cli_env,
        )?;
        let bot_output = cli_stdout(&bot).context("bot create")?;
        let bot_id = parse_prefixed_id(&bot_output, "Created Bot ")?;
        let chat_id = parse_prefixed_id(&bot_output, "  Chat: ")?;

        for process in &mut spaces {
            process.stop()?;
        }
        spaces.clear();
        let standing = seed_standing_work(&admin, space_id, bot_id, chat_id, owner_id).await?;
        for index in 0..3 {
            let home = root.path().join(format!("space-{index}"));
            let mut env = space_env.clone();
            set_env(&mut env, "NEHA_HOME", home.to_string_lossy().into_owned());
            spaces.push(Process::start(
                Path::new(BINARY),
                "space",
                &env,
                process_log(root.path(), "space", index + 10),
            )?);
        }
        if let Err(error) = client.command(CommandCall::PreferenceList).await {
            anyhow::bail!(
                "the restarted Space refused a command: {error:#}\n{}",
                evidence_tail(root.path())
            );
        }

        Ok(Self {
            root,
            admin,
            token,
            space_id,
            chat_id,
            computer_id,
            space_url,
            _gateway_forwarder: gateway_forwarder,
            _gateway: gateway,
            _host: host,
            _model: model,
            _supervisor: supervisor,
            spaces,
            space_env,
            next_process: 30,
            _worker: worker,
            workspace,
            s3_endpoint,
            standing,
        })
    }

    fn client(&self) -> CommandClient {
        CommandClient::gateway(&self.space_url, self.token.clone())
    }

    fn direct_client(&self, addr: SocketAddr) -> CommandClient {
        let port = Url::parse(&self.space_url)
            .ok()
            .and_then(|url| url.port())
            .context("Space URL port")
            .expect("the saved Space URL has a port");
        CommandClient::direct(
            addr,
            self.token.clone(),
            GATEWAY_SECRET,
            format!("home.localhost:{port}"),
        )
    }

    async fn owner(&self) -> Result<Option<Uuid>> {
        Ok(
            sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
                .bind(self.space_id.as_uuid())
                .fetch_optional(&self.admin)
                .await?,
        )
    }

    async fn owner_addr(&self, pod: Uuid) -> Result<Option<SocketAddr>> {
        let address: Option<String> =
            sqlx::query_scalar("SELECT pod_addr FROM cluster_nodes WHERE pod_id = $1")
                .bind(pod)
                .fetch_optional(&self.admin)
                .await?;
        Ok(address.and_then(|address| address.parse().ok()))
    }

    async fn count_events(&self, kind: &str, contains: &str) -> Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE space_id = $1 AND kind = $2 AND data LIKE $3",
        )
        .bind(self.space_id.as_uuid())
        .bind(kind)
        .bind(format!("%{contains}%"))
        .fetch_one(&self.admin)
        .await?)
    }

    async fn prepare_replacement(&mut self) -> Result<Process> {
        let home = self
            .root
            .path()
            .join(format!("space-replacement-{}", self.next_process));
        support::write_cluster_config(&home, &self.s3_endpoint)?;
        let mut env = self.space_env.clone();
        set_env(&mut env, "NEHA_HOME", home.to_string_lossy().into_owned());
        let process = Process::start(
            Path::new(BINARY),
            "space",
            &env,
            process_log(self.root.path(), "space", self.next_process),
        )?;
        self.next_process += 1;
        Ok(process)
    }

    async fn replace_space(&mut self, index: usize) -> Result<()> {
        let process = self.prepare_replacement().await?;
        self.spaces[index] = process;
        Ok(())
    }

    fn persist_evidence(&self, round: usize) -> Result<()> {
        let Some(directory) = std::env::var_os("NEHA_CHAOS_EVIDENCE_DIR") else {
            return Ok(());
        };
        let directory = PathBuf::from(directory).join(format!("round-{round:02}"));
        std::fs::create_dir_all(&directory)?;
        for entry in std::fs::read_dir(self.root.path())? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "log") {
                std::fs::copy(&path, directory.join(entry.file_name()))?;
            }
        }
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real PostgreSQL multi-process chaos; run with just test-chaos"]
async fn ten_process_kill_rounds_preserve_the_record_and_resume_runs() -> Result<()> {
    let mut cluster = Cluster::start().await?;
    let mut random = 0x5eed_u64;
    let mut rows = Vec::new();
    let mut previous_kill_at: Option<Instant> = None;
    let rounds = std::env::var("NEHA_CHAOS_ROUNDS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|rounds| *rounds > 0)
        .unwrap_or(10);
    println!("round,rto_ms,rpo,resume,standing_due");
    println!(
        "first_step,round,phase,since_prev_kill_ms,supervisor_token_ms,replacement_ready_ms,worker_online_ms,computer_online_ms,first_command_ms,first_command_done_ms,model_request_ms,model_response_ms,approval_pending_ms,approval_approved_ms,action_finished_ms,run_reply_ms,step1_log_ms,first_step_ms,status"
    );
    for round in 0..rounds {
        let marker = format!("r{round}");
        let mut first_step = FirstStepTiming::new(
            round + 1,
            if round == 0 {
                "initial"
            } else {
                "after-takeover"
            },
            previous_kill_at,
        );
        first_step.capture_supervisor(&cluster);
        let mut last_acked = Seq::ZERO;
        let mut acked = Vec::new();
        for index in 0..12 {
            let sharing = if index % 2 == 0 {
                ComputerSharing::Exclusive
            } else {
                ComputerSharing::Shared
            };
            if index == 0 {
                first_step.first_command_ms = Some(first_step.elapsed_ms());
            }
            let command_started = Instant::now();
            let (_, committed) = cluster
                .client()
                .command(CommandCall::ComputerUpdate(ComputerUpdate {
                    computer: cluster.computer_id,
                    sharing: Some(sharing),
                    workspace: None,
                    screen_geometry: None,
                }))
                .await?;
            if index == 0 {
                first_step.first_command_done_ms = Some(command_started.elapsed().as_millis());
            }
            last_acked = committed.context("preference commit cursor")?;
            acked.push(last_acked);
        }
        let replies_before = cluster.count_events("neha.run.reply", "").await?;
        let actions_before = cluster.count_events("neha.action.finished", "").await?;
        cluster._model.hold_after_step(1);
        for seq in &acked {
            let count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1 AND seq = $2")
                    .bind(cluster.space_id.as_uuid())
                    .bind(seq.as_i64())
                    .fetch_one(&cluster.admin)
                    .await?;
            assert_eq!(count, 1, "acknowledged cursor {seq} exists before kill");
        }
        let (sent, _) = cluster
            .client()
            .command(CommandCall::MessageSend(MessageSend {
                chat: cluster.chat_id,
                text: format!("CHAOS_RUN:{marker}"),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: None,
                in_flight_mode: Some(InFlightMode::Queue),
                app_context: Vec::new(),
                locale: None,
            }))
            .await?;
        let run = sent["targets"][0]["run"]
            .as_str()
            .context("queued run")?
            .parse::<Id>()?;
        wait_for_first_step(
            &cluster,
            &marker,
            replies_before,
            actions_before,
            &mut first_step,
        )
        .await?;

        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        tokio::time::sleep(Duration::from_millis(random % 300)).await;
        let old_owner = cluster.owner().await?.context("Space owner")?;
        let old_addr = cluster
            .owner_addr(old_owner)
            .await?
            .context("owner address")?;
        let index = cluster
            .spaces
            .iter()
            .position(|process| process.addr == old_addr)
            .context("owner process")?;
        let replacement = cluster.prepare_replacement().await?;
        first_step.replacement_ready_ms = Some(first_step.elapsed_ms());
        first_step.capture_model(&cluster, &marker);
        first_step.print();
        let killed_wall = Timestamp::now();
        let killed_at = Instant::now();
        previous_kill_at = Some(killed_at);
        cluster.spaces[index].signal("KILL")?;
        cluster.spaces[index] = replacement;
        let mut timing = TakeoverTiming::new(round + 1, killed_wall);
        timing.capture_lease(&cluster).await?;
        let rto = wait_for_takeover(&cluster, old_owner, killed_at, &mut timing).await?;
        // The harness drains each child's log through a separate thread. Give
        // that thread a bounded turn before correlating the routing events.
        tokio::time::sleep(Duration::from_millis(250)).await;
        timing.observe_logs(&cluster);
        timing.print();
        if rto > RTO_GATE {
            cluster.persist_evidence(round + 1)?;
        }
        // The lease expires 15 s after the last heartbeat; the placement poll
        // adds up to 1 s and activation plus scheduler jitter on a shared CI
        // runner the rest. The first hosted run measured 15.6 s and 16.1 s.
        assert!(rto <= RTO_GATE, "RTO was {rto:?}");

        let next = wait_for_events_after(&cluster, last_acked).await?;
        assert!(
            next.first().context("next event")?.seq > last_acked,
            "the first readable event is after the acknowledged cursor"
        );
        let first_acked = *acked.first().context("acknowledged cursor")?;
        let history = events_through(&cluster, first_acked, last_acked).await?;
        let acked_count = acked.len();
        let mut missing = 0_i64;
        for seq in acked {
            let count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1 AND seq = $2")
                    .bind(cluster.space_id.as_uuid())
                    .bind(seq.as_i64())
                    .fetch_one(&cluster.admin)
                    .await?;
            if count == 0 {
                missing += 1;
            }
            if !history.iter().any(|event| event.seq == seq) {
                missing += 1;
            }
        }
        assert_eq!(
            missing, 0,
            "acknowledged cursors are missing after takeover"
        );
        let rpo = format!("zero-loss-{acked_count}");
        cluster._model.release_step();

        let resume_step = wait_for_run_success(&cluster, &run, &marker).await?;
        cluster
            .client()
            .command(CommandCall::PreferenceList)
            .await?;
        let due = cluster.standing[round % cluster.standing.len()].1;
        println!(
            "{},{},{},step-{},{}",
            round + 1,
            rto.as_millis(),
            rpo,
            resume_step,
            due.as_microseconds()
        );
        rows.push((round + 1, rto));
    }

    pause_resume_fences_the_old_owner(&mut cluster).await?;
    verify_standing_work(&cluster).await?;
    println!("chaos rounds: {}", rows.len());
    Ok(())
}

async fn events_through(
    cluster: &Cluster,
    first_acked: Seq,
    target: Seq,
) -> Result<Vec<neha::record::Event>> {
    // The Command contract expires a cursor more than 2000 Events behind.
    // Keep headroom for Events committed after `target` while long probes run.
    const HISTORY_WINDOW: i64 = 1_000;
    let mut cursor = Seq::from_i64(target.as_i64().saturating_sub(HISTORY_WINDOW).max(0))
        .context("history window start")?;
    assert!(
        cursor.as_i64() <= first_acked.as_i64(),
        "the history window must cover every acknowledged cursor: start={cursor}, first={first_acked}"
    );
    let mut events = Vec::new();
    loop {
        let page = cluster.client().events_after(cursor, 500).await?;
        if page.is_empty() {
            return Ok(events);
        }
        cursor = page.last().context("event page")?.seq;
        events.extend(page);
        if cursor >= target {
            return Ok(events);
        }
    }
}

async fn wait_for_takeover(
    cluster: &Cluster,
    old_owner: Uuid,
    killed_at: Instant,
    timing: &mut TakeoverTiming,
) -> Result<Duration> {
    let heartbeat_age: Option<f64> = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM (now() - last_heartbeat))::float8 \
         FROM cluster_nodes WHERE pod_id = $1",
    )
    .bind(old_owner)
    .fetch_optional(&cluster.admin)
    .await?;
    timing.heartbeat_age = heartbeat_age.map(|seconds| Duration::from_secs_f64(seconds.max(0.0)));
    println!(
        "takeover_entry,round={},heartbeat_age_ms={}",
        timing.round,
        optional_millis(timing.heartbeat_age)
    );
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(owner) = cluster.owner().await?
                && owner != old_owner
                && let Some(addr) = cluster.owner_addr(owner).await?
            {
                if timing.owner_changed.is_none() {
                    timing.owner_changed = Some(killed_at.elapsed());
                }
                let direct = cluster.direct_client(addr);
                if direct
                    .command_with_id(Id::new(), CommandCall::PreferenceList)
                    .await
                    .is_ok()
                {
                    timing.first_command = Some(killed_at.elapsed());
                    return Ok(killed_at.elapsed());
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    if result.is_err() {
        timing.observe_logs(cluster);
        timing.print();
        let _ = cluster.persist_evidence(timing.round);
        let owner = cluster.owner().await?;
        let nodes = sqlx::query_as::<_, (Uuid, String, String, bool, Option<String>)>(
            "SELECT pod_id, pod_addr, last_heartbeat::text, draining, app_version \
             FROM cluster_nodes ORDER BY last_heartbeat DESC",
        )
        .fetch_all(&cluster.admin)
        .await?;
        let space_logs = cluster
            .spaces
            .iter()
            .enumerate()
            .map(|(index, process)| format!("SPACE {index}:\n{}", process.log()))
            .collect::<Vec<_>>()
            .join("\n");
        anyhow::bail!(
            "takeover deadline\nowner={owner:?}\nnodes={nodes:?}\ntiming={timing:?}\n{space_logs}\nGATEWAY:\n{}\nWORKER:\n{}\nHOST:\n{}",
            cluster._gateway.log(),
            cluster._worker.log(),
            cluster._host.log()
        );
    }
    result.context("takeover deadline")?
}

fn optional_micros(value: Option<Timestamp>) -> String {
    value
        .map(|value| value.as_microseconds().to_string())
        .unwrap_or_else(|| "none".to_owned())
}

fn optional_millis(value: Option<Duration>) -> String {
    value
        .map(|value| value.as_millis().to_string())
        .unwrap_or_else(|| "none".to_owned())
}

fn optional_u128(value: Option<u128>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "none".to_owned())
}

fn optional_i128(value: Option<i128>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "none".to_owned())
}

fn event_offset(log: &str, event: &str, space: Option<&str>, after: Timestamp) -> Option<Duration> {
    log.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|value| value["event"].as_str() == Some(event))
        .filter(|value| space.is_none_or(|space| value["space"].as_str() == Some(space)))
        .filter_map(|value| value["timestamp"].as_str()?.parse::<jiff::Timestamp>().ok())
        .filter_map(|timestamp| {
            let offset = timestamp.as_microsecond() - after.as_microseconds();
            u64::try_from(offset).ok().map(Duration::from_micros)
        })
        .min()
}

fn event_numbers(log: &str, event: &str, field: &str, after: Timestamp) -> Vec<u64> {
    log.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|value| value["event"].as_str() == Some(event))
        .filter_map(|json| {
            let timestamp = json["timestamp"]
                .as_str()?
                .parse::<jiff::Timestamp>()
                .ok()?;
            Some((json, timestamp))
        })
        .filter(|(_, timestamp)| timestamp.as_microsecond() >= after.as_microseconds())
        .filter_map(|(json, _)| json[field].as_u64())
        .collect()
}

fn event_offsets(log: &str, event: &str, after: Timestamp) -> Vec<Duration> {
    log.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|value| value["event"].as_str() == Some(event))
        .filter_map(|value| value["timestamp"].as_str()?.parse::<jiff::Timestamp>().ok())
        .filter_map(|timestamp| {
            let offset = timestamp.as_microsecond() - after.as_microseconds();
            u64::try_from(offset).ok().map(Duration::from_micros)
        })
        .collect()
}

async fn wait_for_events_after(cluster: &Cluster, cursor: Seq) -> Result<Vec<neha::record::Event>> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = cluster.client().events_after(cursor, 100).await?;
            if !events.is_empty() {
                return Ok(events);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("events after cursor")?
}

async fn wait_for_first_step(
    cluster: &Cluster,
    marker: &str,
    replies_before: i64,
    actions_before: i64,
    timing: &mut FirstStepTiming,
) -> Result<()> {
    // Setup budget, not a latency assertion: the Worker, the mock Model, and
    // the approval loop share a loaded CI runner. The first hosted runs needed
    // up to 45 s here.
    let result = tokio::time::timeout(Duration::from_secs(90), async {
        if worker_online(&cluster._worker.log()) {
            timing.worker_online_ms = Some(0);
        }
        if computer_online(cluster).await.unwrap_or(false) {
            timing.computer_online_ms = Some(0);
        }
        let mut iteration = 1_u32;
        loop {
            approve_pending(cluster, Some(&mut *timing)).await?;
            let actions = cluster.count_events("neha.action.finished", "").await?;
            if actions > actions_before {
                let elapsed = timing.elapsed_ms();
                timing.action_finished_ms.get_or_insert(elapsed);
            }
            let replies = cluster.count_events("neha.run.reply", "").await?;
            if replies > replies_before {
                let elapsed = timing.elapsed_ms();
                timing.run_reply_ms.get_or_insert(elapsed);
            }
            if actions > actions_before
                && replies > replies_before
                && find_steps_log(&cluster.workspace)
                    .map(|path| {
                        std::fs::read_to_string(path)
                            .unwrap_or_default()
                            .contains(&format!("{marker}-step1"))
                    })
                    .unwrap_or(false)
            {
                timing.step1_log_ms = Some(timing.elapsed_ms());
                return Ok(());
            }
            if iteration.is_multiple_of(10) {
                if timing.worker_online_ms.is_none() && worker_online(&cluster._worker.log()) {
                    timing.worker_online_ms = Some(timing.elapsed_ms());
                }
                if timing.computer_online_ms.is_none()
                    && computer_online(cluster).await.unwrap_or(false)
                {
                    timing.computer_online_ms = Some(timing.elapsed_ms());
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            iteration = iteration.wrapping_add(1);
        }
    })
    .await;
    match result {
        Ok(Ok(())) => {
            timing.first_step_ms = Some(timing.elapsed_ms());
            timing.status = "ok";
            timing.capture_model(cluster, marker);
            Ok(())
        }
        Ok(Err(error)) => {
            timing.first_step_ms = Some(timing.elapsed_ms());
            timing.status = "error";
            timing.capture_model(cluster, marker);
            timing.print();
            let _ = cluster.persist_evidence(timing.round);
            Err(error)
        }
        Err(_) => {
            timing.first_step_ms = Some(timing.elapsed_ms());
            timing.status = "timeout";
            timing.capture_model(cluster, marker);
            timing.print();
            let _ = cluster.persist_evidence(timing.round);
            anyhow::bail!("first step deadline\n{timing}")
        }
    }
}

async fn approve_pending(
    cluster: &Cluster,
    mut timing: Option<&mut FirstStepTiming>,
) -> Result<()> {
    let (list, _) = cluster
        .client()
        .command(CommandCall::ApprovalList {
            chat: Some(cluster.chat_id),
        })
        .await?;
    if let Some(approvals) = list.as_array() {
        if !approvals.is_empty()
            && let Some(timing) = timing.as_mut()
        {
            let elapsed = timing.elapsed_ms();
            timing.approval_pending_ms.get_or_insert(elapsed);
        }
        for approval in approvals {
            let id = approval["approval"]
                .as_str()
                .context("approval id")?
                .parse::<Id>()?;
            cluster
                .client()
                .command(CommandCall::ApprovalDecide {
                    approval: id,
                    allow: true,
                    lasting: true,
                    outgoing_draft: None,
                })
                .await?;
            if let Some(timing) = timing.as_mut() {
                let elapsed = timing.elapsed_ms();
                timing.approval_approved_ms.get_or_insert(elapsed);
            }
        }
    }
    Ok(())
}

fn worker_online(log: &str) -> bool {
    let mut online = false;
    for line in log.lines() {
        if line.contains("Connected to http://") {
            online = true;
            continue;
        }
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match event["event"].as_str() {
            Some("computer.connected") => online = true,
            Some("computer.connect.failed") => online = false,
            _ => {}
        }
    }
    online
}

async fn computer_online(cluster: &Cluster) -> Option<bool> {
    let (list, _) = cluster
        .client()
        .command(CommandCall::ComputerList)
        .await
        .ok()?;
    Some(list.as_array()?.iter().any(|computer| {
        computer["id"].as_str() == Some(cluster.computer_id.to_string().as_str())
            && computer["online"].as_bool() == Some(true)
    }))
}

async fn wait_for_run_success(cluster: &Cluster, run: &Id, marker: &str) -> Result<usize> {
    // Resume budget for the same reason as the first-step wait; the take-over
    // itself is bounded by RTO_GATE.
    let result = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let finished: Option<(String,)> = sqlx::query_as(
                "SELECT data::text FROM events \
                 WHERE space_id = $1 AND kind = 'neha.run.finished' AND data LIKE $2 \
                 ORDER BY seq DESC LIMIT 1",
            )
            .bind(cluster.space_id.as_uuid())
            .bind(format!("%{run}%"))
            .fetch_optional(&cluster.admin)
            .await?;
            if let Some((data,)) = finished {
                let event: RunFinished = serde_json::from_str(&data)?;
                if event.status == neha::record::RunStatus::Succeeded {
                    let path = find_steps_log(&cluster.workspace).context("steps log")?;
                    let text = std::fs::read_to_string(path)?;
                    let mut completed = 0;
                    for step in 1..=3 {
                        let needle = format!("{marker}-step{step}");
                        assert_eq!(
                            text.lines().filter(|line| line.trim() == needle).count(),
                            1,
                            "{needle} must commit exactly once"
                        );
                        completed += 1;
                    }
                    return Ok(completed);
                }
            }
            approve_pending(cluster, None).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if result.is_err() {
        let events = sqlx::query_as::<_, (i64, String, String)>(
            "SELECT seq, kind, data::text FROM events WHERE space_id = $1 \
             AND kind LIKE 'neha.run.%' ORDER BY seq DESC LIMIT 20",
        )
        .bind(cluster.space_id.as_uuid())
        .fetch_all(&cluster.admin)
        .await?;
        let steps = find_steps_log(&cluster.workspace)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        let space_logs = cluster
            .spaces
            .iter()
            .enumerate()
            .map(|(index, process)| format!("SPACE {index}:\n{}", process.log()))
            .collect::<Vec<_>>()
            .join("\n");
        anyhow::bail!(
            "run resume deadline for {run}\nevents={events:?}\nsteps:\n{steps}\n{space_logs}\nWORKER:\n{}",
            cluster._worker.log()
        );
    }
    result.context("run resume deadline")?
}

/// Whether no transaction can block a lease takeover right now.
async fn lease_is_quiet(cluster: &Cluster) -> Result<bool> {
    let writers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE c.relname = 'space_leases' AND n.nspname = current_schema() \
           AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
           AND l.granted AND l.mode <> 'AccessShareLock'",
    )
    .fetch_one(&cluster.admin)
    .await?;
    Ok(writers == 0)
}

/// Waits for a quiet lease window, failing rather than pausing mid-transaction.
async fn wait_for_quiet_lease(cluster: &Cluster) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut quiet_since = None;
    loop {
        if lease_is_quiet(cluster).await? {
            let since = *quiet_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_millis(250) {
                return Ok(());
            }
        } else {
            quiet_since = None;
        }
        if Instant::now() >= deadline {
            anyhow::bail!("the Space did not reach a quiet lease before the pause");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Stops `process` only when its lease row has no open writer.
///
/// `SIGSTOP` keeps the process's open PostgreSQL transactions and their locks,
/// unlike a crash, which closes the connections and releases them. Every
/// Identity write holds `FOR SHARE` on `space_leases` to fence itself, and a
/// takeover's `INSERT ... ON CONFLICT` needs an exclusive lock on that row, so
/// a writer frozen at `SIGSTOP` would block takeover until `SIGCONT`.
///
/// The quiet check before the signal cannot close the window between the last
/// sample and the signal, so verify the stopped process and retry the pause
/// setup with `SIGCONT` when it caught a transaction.
async fn pause_between_write_transactions(cluster: &mut Cluster, index: usize) -> Result<()> {
    for attempt in 0..3 {
        wait_for_quiet_lease(cluster).await?;
        cluster.spaces[index].signal("STOP")?;
        wait_until_stopped(&cluster.spaces[index]).await?;
        if lease_is_quiet(cluster).await? {
            return Ok(());
        }
        cluster.spaces[index].signal("CONT")?;
        if attempt < 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    anyhow::bail!("the owner kept a space_leases lock across three pause attempts")
}

/// Waits for the kernel to report the `SIGSTOP` as delivered.
async fn wait_until_stopped(process: &Process) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &process.pid().to_string()])
            .output()?;
        if String::from_utf8_lossy(&output.stdout)
            .trim_start()
            .starts_with('T')
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            anyhow::bail!("the owner process did not stop after SIGSTOP");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn pause_resume_fences_the_old_owner(cluster: &mut Cluster) -> Result<()> {
    let owner = cluster.owner().await?.context("Space owner")?;
    let addr = cluster.owner_addr(owner).await?.context("owner address")?;
    let index = cluster
        .spaces
        .iter()
        .position(|process| process.addr == addr)
        .context("owner process")?;
    pause_between_write_transactions(cluster, index).await?;
    let started = Instant::now();
    let mut last_drive = Instant::now();
    let mut probe_attempts = 0_u32;
    let mut last_probe_error: Option<String> = None;
    let paused = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if cluster.owner().await? != Some(owner) {
                println!("pause-owner-changed,ms={}", started.elapsed().as_millis());
                return Ok::<(), anyhow::Error>(());
            }
            // Space Gateway attempts at least two seconds apart (the client may
            // retry internally). Before the lease expires the Gateway still
            // routes it to the paused Pod and fails; afterwards it wakes a live
            // replica, which is the activation this test needs.
            if last_drive.elapsed() >= Duration::from_secs(2) {
                last_drive = Instant::now();
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    cluster.client().command(CommandCall::PreferenceList),
                )
                .await;
            }
            if let Some(candidate) = cluster
                .spaces
                .iter()
                .enumerate()
                .find(|(candidate_index, process)| {
                    *candidate_index != index && process.addr != addr
                })
                .map(|(_, process)| process.addr)
            {
                probe_attempts = probe_attempts.saturating_add(1);
                if let Err(error) = cluster
                    .direct_client(candidate)
                    .command_with_id(Id::new(), CommandCall::PreferenceList)
                    .await
                {
                    last_probe_error = Some(format!("{candidate}: {error:#}"));
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if paused.is_err() {
        let heartbeat_age: Option<f64> = sqlx::query_scalar(
            "SELECT EXTRACT(EPOCH FROM (now() - last_heartbeat))::float8 \
             FROM cluster_nodes WHERE pod_id = $1",
        )
        .bind(owner)
        .fetch_optional(&cluster.admin)
        .await?;
        let current_owner = cluster.owner().await?;
        let nodes = sqlx::query_as::<_, (Uuid, String, String, bool)>(
            "SELECT pod_id, pod_addr, last_heartbeat::text, draining FROM cluster_nodes \
             ORDER BY last_heartbeat DESC",
        )
        .fetch_all(&cluster.admin)
        .await?;
        let activity =
            sqlx::query_as::<_, (i32, String, Option<String>, Option<String>, String, String)>(
                "SELECT pid, state, wait_event_type, wait_event, \
                    pg_blocking_pids(pid)::text, left(query, 120) \
             FROM pg_stat_activity WHERE datname = current_database() \
               AND pid <> pg_backend_pid() AND state <> 'idle' ORDER BY pid",
            )
            .fetch_all(&cluster.admin)
            .await
            .unwrap_or_default();
        let locks = sqlx::query_as::<_, (i32, String, String, bool, String)>(
            "SELECT l.pid, l.locktype, l.mode, l.granted, COALESCE(c.relname::text, '') \
             FROM pg_locks l LEFT JOIN pg_class c ON c.oid = l.relation \
             WHERE (l.database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
                    OR l.locktype = 'transactionid') \
               AND (NOT l.granted \
                    OR c.relname::text IN ('space_leases', 'cluster_nodes', 'accounts')) \
             ORDER BY l.granted, l.pid",
        )
        .fetch_all(&cluster.admin)
        .await
        .unwrap_or_default();
        let idle_tx: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND state LIKE 'idle in transaction%'",
        )
        .fetch_one(&cluster.admin)
        .await
        .unwrap_or(-1);
        let _ = cluster.spaces[index].signal("CONT");
        let space_logs = cluster
            .spaces
            .iter()
            .enumerate()
            .map(|(space_index, process)| format!("SPACE {space_index}:\n{}", process.log()))
            .collect::<Vec<_>>()
            .join("\n");
        anyhow::bail!(
            "paused owner takeover\npaused_owner={owner:?}\ncurrent_owner={current_owner:?}\n\
             heartbeat_age_s={heartbeat_age:?}\nprobe_attempts={probe_attempts}\n\
             last_probe_error={last_probe_error:?}\nnodes={nodes:?}\n\
             activity={activity:?}\nlocks={locks:?}\nidle_in_transaction={idle_tx}\n{space_logs}\n\
             GATEWAY:\n{}\nWORKER:\n{}\nHOST:\n{}",
            cluster._gateway.log(),
            cluster._worker.log(),
            cluster._host.log()
        );
    }
    paused.context("paused owner takeover")??;
    cluster.spaces[index].signal("CONT")?;
    let command = Id::new();
    let direct = cluster.direct_client(addr);
    let _ = direct
        .command_with_id(
            command,
            CommandCall::SpaceUpdate {
                welcome_bot: None,
                standing_work_paused: Some(true),
                allow_personal_providers: None,
            },
        )
        .await;
    let written: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM commands WHERE space_id = $1 AND command_id = $2)",
    )
    .bind(cluster.space_id.as_uuid())
    .bind(command.to_string())
    .fetch_one(&cluster.admin)
    .await?;
    // A failed handshake also leaves no command row; this covers the
    // no-frozen-transaction case the pause above sets up.
    assert!(!written, "the resumed stale Owner wrote after takeover");
    cluster.spaces[index].stop()?;
    cluster.replace_space(index).await?;
    println!(
        "pause-resume,elapsed_ms={},stale-write-fenced",
        started.elapsed().as_millis()
    );
    Ok(())
}

async fn verify_standing_work(cluster: &Cluster) -> Result<()> {
    for (work, due) in &cluster.standing {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let row: Option<(i64, String)> = sqlx::query_as(
                    "SELECT at, data::text FROM events \
                     WHERE space_id = $1 AND kind = 'neha.standing_work.fired' AND data LIKE $2 \
                     ORDER BY seq ASC LIMIT 1",
                )
                .bind(cluster.space_id.as_uuid())
                .bind(format!("%{work}%"))
                .fetch_optional(&cluster.admin)
                .await?;
                if let Some((at, data)) = row {
                    let fired: StandingWorkFired = serde_json::from_str(&data)?;
                    assert_eq!(fired.work, *work);
                    let lateness = at - due.as_microseconds();
                    assert!(
                        (-1_000_000..=18_000_000).contains(&lateness),
                        "Standing Work lateness was {lateness}us"
                    );
                    println!(
                        "standing,{},due_us={},fired_us={},lateness_us={}",
                        work,
                        due.as_microseconds(),
                        at,
                        lateness
                    );
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .context("Standing Work firing deadline")??;
    }
    Ok(())
}

fn find_steps_log(root: &Path) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            for entry in std::fs::read_dir(path).ok()? {
                stack.push(entry.ok()?.path());
            }
        } else if path.file_name().is_some_and(|name| name == "steps.log") {
            return Some(path);
        }
    }
    None
}

fn cluster_env(
    home: &Path,
    runtime_url: &str,
    gateway_url: &str,
    supervisor_url: &str,
) -> Vec<(String, String)> {
    vec![
        ("NEHA_HOME".to_owned(), home.to_string_lossy().into_owned()),
        ("NEHA_BIND".to_owned(), "127.0.0.1".to_owned()),
        ("NEHA_DEPLOYMENT_MODE".to_owned(), "cluster".to_owned()),
        ("NEHA_DOMAIN".to_owned(), "localhost".to_owned()),
        ("NEHA_MULTI_SPACE".to_owned(), "1".to_owned()),
        ("NEHA_PUBLIC_URL".to_owned(), "http://localhost".to_owned()),
        ("NEHA_DATABASE_URL".to_owned(), runtime_url.to_owned()),
        ("NEHA_PG_RUNTIME_ROLE".to_owned(), "neha_runtime".to_owned()),
        ("NEHA_PG_GATEWAY_ROLE".to_owned(), "neha_gateway".to_owned()),
        ("NEHA_PG_MAX_CONNECTIONS".to_owned(), "6".to_owned()),
        ("AWS_ACCESS_KEY_ID".to_owned(), "chaos".to_owned()),
        (
            "AWS_SECRET_ACCESS_KEY".to_owned(),
            "chaos-secret".to_owned(),
        ),
        ("AWS_REGION".to_owned(), "us-east-1".to_owned()),
        (
            "NEHA_GATEWAY_SECRET".to_owned(),
            String::from_utf8_lossy(GATEWAY_SECRET).into_owned(),
        ),
        ("NEHA_TRUSTED_PROXIES".to_owned(), "127.0.0.1/32".to_owned()),
        ("NEHA_GATEWAY_URL".to_owned(), gateway_url.to_owned()),
        ("NEHA_HOST_KEY".to_owned(), HOST_KEY.to_owned()),
        ("NEHA_KEK".to_owned(), KEK.to_owned()),
        (
            "NEHA_PASSIVATION_IDLE_SECONDS".to_owned(),
            "3600".to_owned(),
        ),
        (
            "NEHA_WORKER_SUPERVISOR_URL".to_owned(),
            supervisor_url.to_owned(),
        ),
        (
            "NEHA_WORKER_SUPERVISOR_TOKEN".to_owned(),
            "test-supervisor".to_owned(),
        ),
        ("NEHA_WORKER_ALWAYS_ON".to_owned(), "1".to_owned()),
        ("NEHA_WORKER_IDLE_SECONDS".to_owned(), "3600".to_owned()),
        (
            "NEHA_WORKER_IMAGE".to_owned(),
            "neha-worker:chaos".to_owned(),
        ),
        (
            "NEHA_TEST_ALLOW_PRIVATE_MODEL_ENDPOINTS".to_owned(),
            "1".to_owned(),
        ),
        ("NEHA_PROVIDER_KEY".to_owned(), "test-key".to_owned()),
    ]
}

struct LoopbackForwarder {
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl LoopbackForwarder {
    fn start(listeners: Vec<tokio::net::TcpListener>, target: SocketAddr) -> Self {
        let tasks = listeners
            .into_iter()
            .map(|listener| {
                tokio::spawn(async move {
                    loop {
                        let Ok((mut client, _)) = listener.accept().await else {
                            break;
                        };
                        tokio::spawn(async move {
                            if let Ok(mut backend) = tokio::net::TcpStream::connect(target).await {
                                let _ =
                                    tokio::io::copy_bidirectional(&mut client, &mut backend).await;
                            }
                        });
                    }
                })
            })
            .collect();
        Self { tasks }
    }
}

impl Drop for LoopbackForwarder {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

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

fn set_env(env: &mut Vec<(String, String)>, name: &str, value: String) {
    env.retain(|(key, _)| key != name);
    env.push((name.to_owned(), value));
}

fn database_url(base: &str, schema: &str, user: &str, password: &str) -> String {
    let mut url = Url::parse(base).unwrap();
    if !user.is_empty() {
        url.set_username(user).unwrap();
        url.set_password(Some(password)).unwrap();
    }
    url.query_pairs_mut()
        .append_pair("options", &format!("-csearch_path={schema},public"));
    url.to_string()
}

async fn ensure_gateway_role(base: &str) -> Result<()> {
    let mut connection = PgConnection::connect(base).await?;
    sqlx::query(
        "DO $$ BEGIN \
         IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_gateway') THEN \
         CREATE ROLE neha_gateway LOGIN PASSWORD 'neha_gateway'; \
         ELSE ALTER ROLE neha_gateway PASSWORD 'neha_gateway'; \
         END IF; END $$",
    )
    .execute(&mut connection)
    .await?;
    connection.close().await?;
    Ok(())
}

async fn wait_for_operator_token(home: &Path) -> Result<String> {
    let path = home.join("host/operator-token");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(token) = std::fs::read_to_string(&path) {
                return Ok::<_, anyhow::Error>(token.trim().to_owned());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .context("operator token deadline")?
}

async fn setup_operator(gateway_port: u16, token: &str) -> Result<()> {
    let client = reqwest::Client::builder().no_proxy().build()?;
    let response = client
        .post(format!("http://localhost:{gateway_port}/api/host/setup"))
        .header("host", "localhost")
        .header("origin", format!("http://localhost:{gateway_port}"))
        .json(&json!({
            "token": token,
            "email": "owner@example.com",
            "display_name": "Owner",
            "password": PASSWORD,
        }))
        .send()
        .await?;
    if !response.status().is_success() {
        bail!("operator setup failed: {}", response.status());
    }
    Ok(())
}

async fn wait_for_worker(
    supervisor: &SupervisorServer,
    computer: &str,
) -> Result<(String, String)> {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(worker) = supervisor.worker(computer) {
                return Ok::<_, anyhow::Error>(worker);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("Supervisor worker token deadline")?
}

async fn wait_for_computer_online(client: &CommandClient, computer: Id) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (list, _) = client.command(CommandCall::ComputerList).await?;
            if list.as_array().is_some_and(|computers| {
                computers.iter().any(|view| {
                    view["id"].as_str() == Some(computer.to_string().as_str())
                        && view["online"].as_bool() == Some(true)
                })
            }) {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("Worker online deadline")?
}

fn parse_prefixed_id(text: &str, prefix: &str) -> Result<Id> {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .and_then(|value| value.split_whitespace().next())
        .context("identifier in CLI output")?
        .parse()
        .context("parse identifier")
}

#[allow(clippy::too_many_arguments)]
async fn seed_standing_work(
    admin: &PgPool,
    space_id: Id,
    bot_id: Id,
    chat_id: Id,
    owner_id: Id,
) -> Result<Vec<(Id, Timestamp)>> {
    let mut transaction = admin.begin().await?;
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(space_id.to_string())
        .execute(&mut *transaction)
        .await?;
    let mut seq: i64 = sqlx::query_scalar("SELECT last_seq FROM space_cursors")
        .fetch_one(&mut *transaction)
        .await
        .context("read last_seq for Standing Work seed")?;
    let now = Timestamp::now();
    let delay_seconds = std::env::var("NEHA_CHAOS_STANDING_DELAY_SECONDS")
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|seconds| *seconds > 0)
        .unwrap_or(30);
    let mut standing = Vec::new();
    for index in 0..10 {
        let work = Id::new();
        let index = i64::from(index);
        let due = Timestamp::from_microseconds(
            now.as_microseconds() + (delay_seconds + index * 20) * 1_000_000,
        )
        .context("standing due time")?;
        let draft = EventDraft::new(
            EventKind::StandingWorkAdded,
            Author::Bot(bot_id),
            serde_json::to_value(StandingWorkAdded {
                work,
                bot: bot_id,
                conversation: chat_id,
                creator: owner_id,
                name: format!("chaos standing {index}"),
                trigger: StandingTrigger::Schedule(StandingSchedule {
                    at: Some(due),
                    ..Default::default()
                }),
                prompt: "standing work".to_owned(),
                time_zone: "UTC".to_owned(),
            })?,
        )
        .acting(owner_id);
        seq += 1;
        sqlx::query(
            "INSERT INTO events \
             (space_id, seq, kind, class, version, at, author, acting, command, data) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, $9)",
        )
        .bind(space_id.as_uuid())
        .bind(seq)
        .bind(draft.kind.as_str())
        .bind(draft.kind.class().as_str())
        .bind(i64::from(draft.version))
        .bind(due.as_microseconds())
        .bind(serde_json::to_string(&draft.author)?)
        .bind(Some(owner_id.to_string()))
        .bind(serde_json::to_string(&draft.data)?)
        .execute(&mut *transaction)
        .await?;
        standing.push((work, due));
    }
    sqlx::query("UPDATE space_cursors SET last_seq = $1")
        .bind(seq)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT INTO space_next_wakeups (space_id, next_due_at) VALUES ($1, $2) \
         ON CONFLICT(space_id) DO UPDATE SET next_due_at = \
         LEAST(space_next_wakeups.next_due_at, excluded.next_due_at)",
    )
    .bind(space_id.as_uuid())
    .bind(standing[0].1.as_microseconds())
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(standing)
}
