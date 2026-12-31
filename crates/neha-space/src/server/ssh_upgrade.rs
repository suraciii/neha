//! Upgrading an SSH Computer to a Local Computer.
//!
//! An owner turns one of their writable SSH Computers into a Local Computer
//! without leaving the Space. Over the existing SSH connection the Space checks
//! the host is Linux on `x86_64` or `aarch64`, downloads and verifies the
//! release archive for this Space's version, installs the binary under the
//! account's `~/.local/bin`, pairs the server with a ten-minute one-time
//! pairing token passed on the remote command's stdin, and waits for the new
//! Local Computer to come online. The original SSH Computer is never removed.
//!
//! The job runs in the background so a request does not hold the connection
//! for minutes; its state lives in memory for ten minutes after it finishes.
//! Every failure names the step and returns a manual fallback command that
//! never carries the pairing token or the SSH credential.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path as PathParams, State};
use axum::http::StatusCode;
use neha::computer::{ActionResult, ActionStatus};
use neha::diagnostics::scrub_error;
use neha::id::Id;
use neha_ssh::SshTarget;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{ApiError, Authed, SpaceServer};

/// The version this Space's release archive is named for.
const RELEASE_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The release base the default download URLs are built under.
///
/// The version is part of the path so a Space never pairs a version it was not
/// built from with a different release: an older or newer `latest` download
/// would otherwise install a binary that may not speak this Space's protocol.
#[cfg(test)]
const DEFAULT_RELEASE_BASE_PREFIX: &str = "https://github.com/suraciii/neha/releases/download";
/// How long the host check may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long downloading, verifying, and extracting the release may take.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);
/// How long moving the binary into `~/.local/bin` may take.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the remote pairing and service installation may take.
const PAIR_TIMEOUT: Duration = Duration::from_secs(120);
/// How long checking and enabling the account's lingering may take.
const LINGER_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the new Local Computer has to come online after pairing.
const ONLINE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a failed pairing command waits for a late Computer record.
#[cfg(any(test, feature = "test-support"))]
const PAIR_REDEEM_GRACE: Duration = Duration::from_millis(100);
/// How long a failed pairing command waits for a late Computer record.
#[cfg(not(any(test, feature = "test-support")))]
const PAIR_REDEEM_GRACE: Duration = Duration::from_secs(3);
/// The whole job's time budget.
const JOB_TIMEOUT: Duration = Duration::from_secs(300);
/// How often the wait step looks for the new Local Computer.
const WAIT_POLL: Duration = Duration::from_millis(250);
/// How long a finished job stays readable.
const FINISHED_RETENTION: Duration = Duration::from_secs(600);
/// The most jobs one Space keeps at once.
const MAX_JOBS: usize = 64;
/// The largest release base URL a request may name, in bytes.
const MAX_RELEASE_BASE_BYTES: usize = 2048;
/// The longest remote failure detail kept in a job's error, in characters.
const MAX_REMOTE_DETAIL_CHARS: usize = 600;
/// The longest error sentence a job keeps, in characters.
const MAX_ERROR_CHARS: usize = 1024;

/// One step of an upgrade, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Check the host is Linux on a supported architecture and read its home.
    Probe,
    /// Download the release and its checksum, verify, and extract it.
    Download,
    /// Install the binary under `~/.local/bin/neha`.
    Install,
    /// Pair the server and install its user service.
    Pair,
    /// Wait for the new Local Computer to come online.
    Wait,
    /// The job finished successfully.
    Done,
}

impl Step {
    /// The name the HTTP status reports.
    fn name(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::Download => "download",
            Self::Install => "install",
            Self::Pair => "pair",
            Self::Wait => "wait",
            Self::Done => "done",
        }
    }
}

/// The lifecycle state of one job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobState {
    /// The job is still working.
    Running,
    /// The new Local Computer is online.
    Succeeded,
    /// The job stopped before the new Local Computer came online.
    Failed,
}

impl JobState {
    /// The name the HTTP status reports.
    fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }
}

/// One upgrade job as the Space keeps it.
struct Job {
    /// The SSH Computer being upgraded.
    computer: Id,
    /// The User who started the upgrade.
    owner: Id,
    /// Whether the job is still running.
    state: JobState,
    /// The step the job is on, or the step that failed.
    step: Step,
    /// Every step that finished successfully, in order.
    completed: Vec<Step>,
    /// The new Local Computer, once pairing recorded it.
    local: Option<Id>,
    /// The scrubbed failure sentence.
    error: Option<String>,
    /// The manual fallback command shown after a failure.
    manual_command: Option<String>,
    /// When the job ended, for retention.
    finished_at: Option<Instant>,
    /// The background task, so a closing Space can abort it.
    task: Option<tokio::task::JoinHandle<()>>,
}

/// The job table under its lock.
#[derive(Default)]
struct Jobs {
    jobs: HashMap<Id, Job>,
}

impl Jobs {
    /// Drops finished jobs past their retention and evicts the oldest
    /// finished ones so inserting a new job keeps the table bounded.
    fn prune(&mut self, now: Instant) {
        self.jobs.retain(|_, job| match job.finished_at {
            Some(finished) => now.saturating_duration_since(finished) < FINISHED_RETENTION,
            None => true,
        });
        while self.jobs.len() >= MAX_JOBS {
            let oldest = self
                .jobs
                .iter()
                .filter(|(_, job)| job.finished_at.is_some())
                .min_by_key(|(_, job)| job.finished_at)
                .map(|(id, _)| *id);
            let Some(oldest) = oldest else {
                break;
            };
            self.jobs.remove(&oldest);
        }
    }
}

/// The Space's SSH upgrade jobs, in memory.
#[derive(Default)]
pub(crate) struct SshUpgrades {
    inner: Mutex<Jobs>,
}

impl SshUpgrades {
    /// Locks the job table, recovering from a poisoned lock.
    fn lock(&self) -> MutexGuard<'_, Jobs> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Starts one job and returns its identifier.
    ///
    /// The job is inserted and its task is spawned while the table is locked:
    /// the task's first status update waits for this critical section, so a
    /// concurrent [`Self::abort_all`] always finds the handle it must abort.
    fn start(&self, server: &Arc<SpaceServer>, plan: Plan) -> Result<Id, ApiError> {
        let mut jobs = self.lock();
        jobs.prune(Instant::now());
        if server.is_closed() {
            return Err(ApiError::unavailable(
                "the Space is stopping; try the upgrade after it starts again",
            ));
        }
        if jobs
            .jobs
            .values()
            .any(|job| job.state == JobState::Running && job.computer == plan.computer)
        {
            return Err(ApiError::conflict(
                "an upgrade of this SSH Computer is already running",
            ));
        }
        if jobs.jobs.len() >= MAX_JOBS {
            return Err(ApiError::unavailable(
                "too many SSH upgrades are in progress; try again after one finishes",
            ));
        }
        let mut job = Id::new();
        while jobs.jobs.contains_key(&job) {
            job = Id::new();
        }
        jobs.jobs.insert(
            job,
            Job {
                computer: plan.computer,
                owner: plan.owner,
                state: JobState::Running,
                step: Step::Probe,
                completed: Vec::new(),
                local: None,
                error: None,
                manual_command: None,
                finished_at: None,
                task: None,
            },
        );
        let server_task = Arc::clone(server);
        let handle = tokio::spawn(async move {
            run_job(server_task, job, plan).await;
        });
        if let Some(entry) = jobs.jobs.get_mut(&job) {
            entry.task = Some(handle);
        }
        Ok(job)
    }

    /// Returns one job's public status when it belongs to this Computer and
    /// this User.
    fn status(&self, computer: Id, job: Id, owner: Id) -> Option<SshUpgradeStatus> {
        let mut jobs = self.lock();
        jobs.prune(Instant::now());
        let job = jobs.jobs.get(&job)?;
        if job.computer != computer || job.owner != owner {
            return None;
        }
        Some(SshUpgradeStatus {
            state: job.state.name(),
            step: job.step.name(),
            completed: job.completed.iter().map(|step| step.name()).collect(),
            computer: job.local,
            error: job.error.clone(),
            manual_command: job.manual_command.clone(),
        })
    }

    /// Applies one change to a job.
    fn update(&self, job: Id, change: impl FnOnce(&mut Job)) {
        let mut jobs = self.lock();
        if let Some(entry) = jobs.jobs.get_mut(&job) {
            change(entry);
        }
    }

    /// Aborts every running job, as the Space's `close()` requires.
    ///
    /// A Running job's task holds a server handle; aborting it drops that
    /// handle so the home lock can be released. The job is marked failed so a
    /// late reader sees why it stopped.
    pub(crate) fn abort_all(&self) {
        let handles: Vec<tokio::task::JoinHandle<()>> = {
            let mut jobs = self.lock();
            let now = Instant::now();
            let mut handles = Vec::new();
            for job in jobs.jobs.values_mut() {
                if job.state != JobState::Running {
                    continue;
                }
                job.state = JobState::Failed;
                job.error = Some("the Space stopped before the upgrade finished".to_owned());
                job.manual_command = None;
                job.finished_at = Some(now);
                if let Some(handle) = job.task.take() {
                    handles.push(handle);
                }
            }
            handles
        };
        for handle in handles {
            handle.abort();
        }
    }

    /// How many upgrade jobs are still running (tests only).
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn running_count(&self) -> usize {
        self.lock()
            .jobs
            .values()
            .filter(|job| job.state == JobState::Running)
            .count()
    }
}

/// What the Space settles about the Computer before a job starts.
struct Plan {
    /// The SSH Computer being upgraded.
    computer: Id,
    /// The User who started the upgrade.
    owner: Id,
    /// The Computer's current name, used as the new Local Computer's preset
    /// name and in the manual fallback.
    name: String,
    /// The recorded host, for the manual fallback.
    host: String,
    /// The recorded port, for the manual fallback.
    port: u16,
    /// The recorded sign-in account, for the manual fallback.
    username: String,
    /// The release base the download URLs are built under.
    release_base: String,
    /// The Space origin the remote CLI pairs with.
    space_url: String,
}

/// What the task learned about the host while it ran.
struct Task {
    /// The Space, held for the job's duration.
    server: Arc<SpaceServer>,
    /// The job id this task updates.
    job: Id,
    /// The settled plan.
    plan: Plan,
    /// The host's normalized architecture, once probed.
    arch: Option<&'static str>,
    /// The host's absolute home directory, once probed.
    home: Option<String>,
}

/// Why a job stopped short of success.
struct Failure {
    /// The step that failed.
    step: Step,
    /// The scrubbed sentence a person reads.
    message: String,
    /// The new Local Computer, when pairing recorded it before the failure.
    local: Option<Id>,
}

impl Failure {
    /// A failure the Space itself describes.
    fn plain(step: Step, message: impl Into<String>) -> Self {
        Self {
            step,
            message: message.into(),
            local: None,
        }
    }
}

/// Runs one upgrade job to completion and records its outcome.
async fn run_job(server: Arc<SpaceServer>, job: Id, plan: Plan) {
    let deadline = tokio::time::Instant::now() + JOB_TIMEOUT;
    let mut task = Task {
        server,
        job,
        plan,
        arch: None,
        home: None,
    };
    let outcome = task.run(deadline).await;
    task.finish(outcome);
}

impl Task {
    /// Runs every step in order, stopping at the first failure.
    async fn run(&mut self, deadline: tokio::time::Instant) -> Result<Id, Failure> {
        self.check_open(Step::Probe)?;
        self.check_admitted(Step::Probe).await?;
        let (target, generation) = self
            .snapshot()
            .await
            .map_err(|message| Failure::plain(Step::Probe, message))?;
        self.probe(&target, generation, deadline).await?;
        self.advance(Step::Probe, Step::Download);

        self.check_open(Step::Download)?;
        self.check_admitted(Step::Download).await?;
        self.download(&target, generation, deadline).await?;
        self.advance(Step::Download, Step::Install);

        self.check_open(Step::Install)?;
        self.check_admitted(Step::Install).await?;
        self.install(&target, generation, deadline).await?;
        self.advance(Step::Install, Step::Pair);

        self.check_open(Step::Pair)?;
        self.check_admitted(Step::Pair).await?;
        let token = self.pair(&target, generation, deadline).await?;
        self.advance(Step::Pair, Step::Wait);

        self.check_open(Step::Wait)?;
        let local = self.wait(&token, deadline).await?;
        Ok(local)
    }

    /// Refuses to start a step after the Space began closing.
    fn check_open(&self, step: Step) -> Result<(), Failure> {
        if self.server.is_closed() {
            return Err(Failure::plain(
                step,
                "the Space stopped before the upgrade finished",
            ));
        }
        Ok(())
    }

    /// Refuses to keep changing a host after the owner lost the right to.
    ///
    /// A job runs for minutes, so the membership and write gate that let it
    /// start are checked again before every step that writes or reaches the
    /// host. A removed Member cannot keep installing software because the job
    /// started earlier.
    async fn check_admitted(&self, step: Step) -> Result<(), Failure> {
        let context = self.server.command_context();
        crate::commands::admit_write_gate(&context, self.plan.owner, true)
            .await
            .map_err(|error| Failure::plain(step, error.message().to_owned()))
    }

    /// Reads the Computer's settings and generation as one consistent snapshot.
    async fn snapshot(&mut self) -> Result<(SshTarget, u64), String> {
        let computer = self.plan.computer;
        let owner = self.plan.owner;
        let server = Arc::clone(&self.server);
        let ((target, name), generation) = server
            .ssh
            .consistent(computer, || async {
                let state = server
                    .state
                    .read()
                    .map_err(|_| "the Space state is locked".to_owned())?;
                let view = state
                    .computers
                    .get(&computer)
                    .ok_or_else(|| "the SSH Computer no longer exists".to_owned())?;
                if view.owner != owner || view.kind != "ssh" {
                    return Err("the Computer is no longer an SSH Computer you own".to_owned());
                }
                let config = view.ssh.clone().ok_or_else(|| {
                    "the SSH Computer's connection settings are missing".to_owned()
                })?;
                if config.read_only {
                    return Err(neha_ssh::read_only_refusal("ssh_upgrade")
                        .unwrap_or("this SSH Computer is read-only")
                        .to_owned());
                }
                Ok((
                    SshTarget {
                        computer,
                        config,
                        workspace: view.working_dir.clone(),
                    },
                    view.name.clone(),
                ))
            })
            .await?;
        self.plan.name = name;
        Ok((target, generation))
    }

    /// Checks the host's system, architecture, and home directory.
    async fn probe(
        &mut self,
        target: &SshTarget,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> Result<(), Failure> {
        let result = self
            .exec(
                target,
                generation,
                "uname -s".to_owned(),
                Vec::new(),
                PROBE_TIMEOUT,
                deadline,
                Step::Probe,
            )
            .await?;
        let os = self.require_output(&result, Step::Probe, "checking the host's system")?;
        let os = first_line(&os);
        if os != "Linux" {
            return Err(Failure::plain(
                Step::Probe,
                format!(
                    "the SSH host runs {}, not Linux; only a Linux server can be upgraded to a Local Computer",
                    safe_label(&os)
                ),
            ));
        }

        let result = self
            .exec(
                target,
                generation,
                "uname -m".to_owned(),
                Vec::new(),
                PROBE_TIMEOUT,
                deadline,
                Step::Probe,
            )
            .await?;
        let machine =
            self.require_output(&result, Step::Probe, "checking the host's architecture")?;
        let machine = first_line(&machine);
        let arch = match machine.as_str() {
            "x86_64" | "amd64" => "x86_64",
            "aarch64" | "arm64" => "aarch64",
            other => {
                return Err(Failure::plain(
                    Step::Probe,
                    format!(
                        "the SSH host's architecture {} is not supported; only x86_64 and aarch64 Linux servers can be upgraded to a Local Computer",
                        safe_label(other)
                    ),
                ));
            }
        };
        self.arch = Some(arch);

        let result = self
            .exec(
                target,
                generation,
                "printf '%s' \"$HOME\"".to_owned(),
                Vec::new(),
                PROBE_TIMEOUT,
                deadline,
                Step::Probe,
            )
            .await?;
        let raw = self.require_output(&result, Step::Probe, "reading the host's home directory")?;
        let home = raw.trim_end_matches(['\n', '\r']).to_owned();
        if home.is_empty()
            || !home.starts_with('/')
            || home.chars().any(char::is_control)
            || home.len() > 1024
        {
            return Err(Failure::plain(
                Step::Probe,
                "the SSH host did not report an absolute home directory",
            ));
        }
        let home = if home == "/" {
            home
        } else {
            home.trim_end_matches('/').to_owned()
        };
        self.home = Some(home);

        Ok(())
    }

    /// Downloads, verifies, and extracts the release archive on the host.
    async fn download(
        &self,
        target: &SshTarget,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> Result<(), Failure> {
        let arch = self
            .arch
            .ok_or_else(|| Failure::plain(Step::Download, "the host's architecture is unknown"))?;
        let home = self.home.as_deref().ok_or_else(|| {
            Failure::plain(Step::Download, "the host's home directory is unknown")
        })?;
        let archive = archive_name(arch);
        let stage = self.stage(home);
        let script = download_script(home, &stage, &self.plan.release_base, &archive);
        let result = self
            .exec(
                target,
                generation,
                script,
                Vec::new(),
                DOWNLOAD_TIMEOUT,
                deadline,
                Step::Download,
            )
            .await?;
        if result.status == ActionStatus::Succeeded {
            return Ok(());
        }
        Err(self.remote_failure(
            Step::Download,
            "downloading and verifying the release",
            &result,
            None,
        ))
    }

    /// Moves the extracted binary into `~/.local/bin/neha`.
    async fn install(
        &self,
        target: &SshTarget,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> Result<(), Failure> {
        let home = self
            .home
            .as_deref()
            .ok_or_else(|| Failure::plain(Step::Install, "the host's home directory is unknown"))?;
        let stage = self.stage(home);
        let script = install_script(home, &stage);
        let result = self
            .exec(
                target,
                generation,
                script,
                Vec::new(),
                INSTALL_TIMEOUT,
                deadline,
                Step::Install,
            )
            .await?;
        if result.status == ActionStatus::Succeeded {
            return Ok(());
        }
        Err(self.remote_failure(
            Step::Install,
            "installing the neha binary under ~/.local/bin",
            &result,
            None,
        ))
    }

    /// Pairs the server with the Space and installs its user service.
    ///
    /// The token is minted here, passed only on the remote command's stdin,
    /// and zeroized when the step ends. A command that fails after the Space
    /// already recorded the Computer still returns the new Computer in the
    /// failure, so the caller can tell pairing succeeded and only the service
    /// installation failed.
    async fn pair(
        &self,
        target: &SshTarget,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> Result<Zeroizing<String>, Failure> {
        let home = self
            .home
            .as_deref()
            .ok_or_else(|| Failure::plain(Step::Pair, "the host's home directory is unknown"))?;
        let neha = home_path(home, ".local/bin/neha");
        let now = self.server.expiry.clock().now().as_microseconds();
        let issued = self
            .server
            .pair_tokens
            .issue(self.plan.owner, Some(self.plan.name.clone()), now)
            .map_err(|error| Failure::plain(Step::Pair, error.message().to_owned()))?;
        let token = Zeroizing::new(issued.token);
        let command = format!(
            "HOME={} {} computer pair --space {} --connect-stdin --install-service --yes",
            quote(home),
            quote(&neha),
            quote(&self.plan.space_url),
        );
        let stdin = format!("{}\n", token.as_str()).into_bytes();
        let result = self
            .exec(
                target,
                generation,
                command,
                stdin,
                PAIR_TIMEOUT,
                deadline,
                Step::Pair,
            )
            .await?;
        if result.status == ActionStatus::Succeeded {
            if self.linger_enabled(target, generation, deadline).await {
                return Ok(token);
            }
            // Without lingering the user manager stops when the last SSH
            // session ends, and the service it started with it. Report that
            // instead of a success that goes offline minutes later.
            let local = self.server.pair_tokens.redeemed_computer(&token);
            let user = safe_label(&self.plan.username);
            let quoted_user = quote(&self.plan.username);
            let message = match local {
                Some(local) => format!(
                    "the server was paired and Local Computer {local} was created, but the user service is not set to keep running after logout (lingering is off for {user}); run `sudo loginctl enable-linger {quoted_user}` on the server, then `neha computer service install` or `neha computer run`"
                ),
                None => format!(
                    "the server was paired, but the user service is not set to keep running after logout (lingering is off for {user}); run `sudo loginctl enable-linger {quoted_user}` on the server, then `neha computer service install` or `neha computer run`"
                ),
            };
            return Err(Failure {
                step: Step::Pair,
                message,
                local,
            });
        }
        // The remote command can fail while the Space is still recording the
        // Computer its request created, so give a late redemption a short
        // grace before calling pairing a failure.
        let mut local = self.server.pair_tokens.redeemed_computer(&token);
        if local.is_none() {
            let until = (tokio::time::Instant::now() + PAIR_REDEEM_GRACE).min(deadline);
            while tokio::time::Instant::now() < until {
                tokio::time::sleep(WAIT_POLL).await;
                local = self.server.pair_tokens.redeemed_computer(&token);
                if local.is_some() {
                    break;
                }
            }
        }
        let detail = remote_detail(&result, Some(&token));
        let message = match (local, detail.is_empty()) {
            (Some(local), false) => format!(
                "the server was paired and Local Computer {local} was created, but the remote pairing and service-install command failed: {detail}"
            ),
            (Some(local), true) => format!(
                "the server was paired and Local Computer {local} was created, but the remote pairing and service-install command failed"
            ),
            (None, false) => format!("pairing the server failed: {detail}"),
            (None, true) => format!(
                "pairing the server failed: {}",
                result
                    .error
                    .as_deref()
                    .unwrap_or("the remote command did not succeed")
            ),
        };
        Err(Failure {
            step: Step::Pair,
            message,
            local,
        })
    }

    /// Tries to enable lingering for the SSH account and reports whether the
    /// user service will keep running after the last session ends.
    async fn linger_enabled(
        &self,
        target: &SshTarget,
        generation: u64,
        deadline: tokio::time::Instant,
    ) -> bool {
        let user = quote(&self.plan.username);
        let command = format!(
            "loginctl enable-linger {user} >/dev/null 2>&1; loginctl show-user {user} -p Linger 2>/dev/null || true"
        );
        let Ok(result) = self
            .exec(
                target,
                generation,
                command,
                Vec::new(),
                LINGER_TIMEOUT,
                deadline,
                Step::Pair,
            )
            .await
        else {
            return false;
        };
        if result.status != ActionStatus::Succeeded {
            return false;
        }
        let stdout = result
            .output
            .shell
            .as_deref()
            .map_or(result.output.text.as_str(), |shell| shell.stdout.as_str());
        stdout.lines().any(|line| line.trim() == "Linger=yes")
    }

    /// Waits for the new Local Computer to come online.
    async fn wait(&self, token: &str, deadline: tokio::time::Instant) -> Result<Id, Failure> {
        let limit = (tokio::time::Instant::now() + ONLINE_TIMEOUT).min(deadline);
        let mut local = None;
        loop {
            if self.server.is_closed() {
                return Err(Failure {
                    step: Step::Wait,
                    message: "the Space stopped before the new Local Computer came online"
                        .to_owned(),
                    local,
                });
            }
            if local.is_none() {
                local = self.server.pair_tokens.redeemed_computer(token);
            }
            if let Some(computer) = local
                && self.server.links.online(computer)
            {
                return Ok(computer);
            }
            let now = tokio::time::Instant::now();
            if now >= limit {
                break;
            }
            tokio::time::sleep(WAIT_POLL.min(limit.saturating_duration_since(now))).await;
        }
        let message = match local {
            Some(computer) => format!(
                "the new Local Computer {computer} was paired, but its daemon did not come online within {}s",
                ONLINE_TIMEOUT.as_secs()
            ),
            None => format!(
                "the Space received no new Local Computer from the pairing within {}s",
                ONLINE_TIMEOUT.as_secs()
            ),
        };
        Err(Failure {
            step: Step::Wait,
            message,
            local,
        })
    }

    /// Runs one remote command within the job's remaining time.
    ///
    /// Every remote command is bounded: the step's own limit and the job's
    /// overall deadline both apply, so no step can hold the job (and the server
    /// handle it owns) past its budget.
    #[allow(clippy::too_many_arguments)]
    async fn exec(
        &self,
        target: &SshTarget,
        generation: u64,
        command: String,
        stdin: Vec<u8>,
        timeout: Duration,
        deadline: tokio::time::Instant,
        step: Step,
    ) -> Result<ActionResult, Failure> {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(Failure::plain(step, "the upgrade ran past its time budget"));
        }
        let timeout = timeout.min(remaining);
        Ok(self
            .server
            .ssh
            .exec_once(target, generation, command, stdin, timeout)
            .await)
    }

    /// Reads a probe command's complete stdout, or explains why it has none.
    fn require_output(
        &self,
        result: &ActionResult,
        step: Step,
        what: &str,
    ) -> Result<String, Failure> {
        if result.status != ActionStatus::Succeeded {
            return Err(self.remote_failure(step, what, result, None));
        }
        match result.output.shell.as_deref() {
            Some(shell) => Ok(shell.stdout.clone()),
            None => Err(Failure::plain(
                step,
                format!("{what} returned no answer from the SSH host"),
            )),
        }
    }

    /// Describes a remote command that did not succeed, with its output
    /// scrubbed of secrets.
    fn remote_failure(
        &self,
        step: Step,
        what: &str,
        result: &ActionResult,
        token: Option<&str>,
    ) -> Failure {
        let detail = remote_detail(result, token);
        let reason = result
            .error
            .as_deref()
            .unwrap_or("the remote command did not succeed");
        let message = if detail.is_empty() {
            format!("{what} failed: {reason}")
        } else {
            format!("{what} failed: {detail}")
        };
        Failure::plain(step, message)
    }

    /// Marks a step complete and moves the job to the next one.
    fn advance(&self, from: Step, to: Step) {
        self.server.ssh_upgrades.update(self.job, |job| {
            if job.state != JobState::Running {
                return;
            }
            if !job.completed.contains(&from) {
                job.completed.push(from);
            }
            job.step = to;
        });
    }

    /// Records the task's outcome.
    fn finish(&self, outcome: Result<Id, Failure>) {
        self.server.ssh_upgrades.update(self.job, |job| {
            if job.state != JobState::Running {
                job.task = None;
                return;
            }
            match outcome {
                Ok(local) => {
                    if !job.completed.contains(&Step::Wait) {
                        job.completed.push(Step::Wait);
                    }
                    job.step = Step::Done;
                    job.state = JobState::Succeeded;
                    job.local = Some(local);
                    job.error = None;
                    job.manual_command = None;
                }
                Err(failure) => {
                    let local = failure.local.or(job.local);
                    job.step = failure.step;
                    job.state = JobState::Failed;
                    job.local = local;
                    // Remote output was scrubbed where it entered the message;
                    // the Space's own sentences are safe to show as written.
                    // Running them through the diagnostic scrubber again would
                    // cut an apostrophe such as "host's" as a quoted value.
                    let message = failure.message;
                    job.error = Some(if message.chars().count() > MAX_ERROR_CHARS {
                        message.chars().take(MAX_ERROR_CHARS).collect()
                    } else {
                        message
                    });
                    job.manual_command = Some(manual_command(
                        &self.plan,
                        self.arch,
                        self.home.as_deref(),
                        local,
                    ));
                }
            }
            job.finished_at = Some(Instant::now());
            job.task = None;
        });
    }

    /// The remote staging directory this job owns.
    fn stage(&self, home: &str) -> String {
        home_path(home, &format!(".cache/neha-upgrade-{}", self.job))
    }
}

/// What one upgrade request or status answer carries.
#[derive(Deserialize)]
pub(super) struct SshUpgradeRequest {
    /// The caller's explicit agreement to modify the server.
    #[serde(default)]
    confirm: bool,
    /// A custom release base replacing the default GitHub release URL.
    #[serde(default)]
    release_base: Option<String>,
}

/// The answer to a request that started an upgrade.
#[derive(Serialize)]
pub(super) struct SshUpgradeStarted {
    /// The job to poll.
    job: Id,
}

/// The public state of one upgrade job.
#[derive(Debug, Serialize)]
pub(super) struct SshUpgradeStatus {
    /// `running`, `succeeded`, or `failed`.
    state: &'static str,
    /// The step the job is on, or the step that failed.
    step: &'static str,
    /// The steps that finished successfully, in order.
    completed: Vec<&'static str>,
    /// The new Local Computer, once pairing recorded it.
    #[serde(skip_serializing_if = "Option::is_none")]
    computer: Option<Id>,
    /// Why the job failed, scrubbed of secrets.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// The manual fallback command after a failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    manual_command: Option<String>,
}

/// Starts upgrading one SSH Computer to a Local Computer.
///
/// Only the Computer's owner may start it, the Computer must be a writable SSH
/// Computer, and the request must say `"confirm": true` because it installs
/// software and a service on the host. One Computer runs at most one upgrade at
/// a time.
pub(super) async fn computer_ssh_upgrade(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(computer): PathParams<String>,
    Json(request): Json<SshUpgradeRequest>,
) -> Result<(StatusCode, Json<SshUpgradeStarted>), ApiError> {
    if !request.confirm {
        return Err(ApiError::invalid_argument(
            "upgrading an SSH Computer needs explicit confirmation: send \"confirm\": true",
        ));
    }
    // The job changes a host for minutes; a Member who already left must not
    // start it.
    let context = server.command_context();
    crate::commands::admit_write_gate(&context, account.id, true).await?;
    let computer: Id = computer
        .parse()
        .map_err(|_| ApiError::not_found("no such Computer"))?;
    let release_base = match request.release_base.as_deref() {
        Some(base) => normalize_release_base(base)?,
        None => default_release_base(),
    };
    let plan = plan(&server, account.id, computer, release_base)?;
    let job = server.ssh_upgrades.start(&server, plan)?;

    Ok((StatusCode::ACCEPTED, Json(SshUpgradeStarted { job })))
}

/// Reports one upgrade job's state.
///
/// A job belongs to the Computer and the User that started it; any other
/// caller sees the same 404 as an unknown job.
pub(super) async fn computer_ssh_upgrade_status(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams((computer, job)): PathParams<(String, String)>,
) -> Result<Json<SshUpgradeStatus>, ApiError> {
    let not_found = || ApiError::not_found("no such upgrade job");
    let computer: Id = computer.parse().map_err(|_| not_found())?;
    let job: Id = job.parse().map_err(|_| not_found())?;
    server
        .ssh_upgrades
        .status(computer, job, account.id)
        .map(Json)
        .ok_or_else(not_found)
}

/// Settles the Computer and the release base into one plan.
fn plan(
    server: &SpaceServer,
    owner: Id,
    computer: Id,
    release_base: String,
) -> Result<Plan, ApiError> {
    let space_url = space_url(server).ok_or_else(|| {
        ApiError::unavailable(
            "this Space has no reachable address for the server to pair with; start it with a public URL",
        )
    })?;
    let state = server
        .state
        .read()
        .map_err(|_| ApiError::internal("the Space state is locked"))?;
    let Some(view) = state.computers.get(&computer) else {
        return Err(ApiError::not_found("no such Computer"));
    };
    if view.owner != owner {
        return Err(ApiError::not_found("no such Computer"));
    }
    if view.kind != "ssh" {
        return Err(ApiError::invalid_argument(
            "only an SSH Computer can be upgraded to a Local Computer",
        ));
    }
    let config = view
        .ssh
        .clone()
        .ok_or_else(|| ApiError::internal("an SSH Computer records its connection settings"))?;
    if config.read_only {
        return Err(ApiError::invalid_argument(
            neha_ssh::read_only_refusal("ssh_upgrade")
                .unwrap_or("this SSH Computer is read-only, so it cannot be upgraded"),
        ));
    }

    Ok(Plan {
        computer,
        owner,
        name: view.name.clone(),
        host: config.host,
        port: config.port,
        username: config.username,
        release_base,
        space_url,
    })
}

/// Returns the origin the upgraded server pairs with: the public URL when the
/// Space serves one, else the loopback listener this process bound.
fn space_url(server: &SpaceServer) -> Option<String> {
    if let Some(public) = &server.public_url {
        return Some(public.trim_end_matches('/').to_owned());
    }
    server
        .runtime
        .lock()
        .ok()
        .and_then(|runtime| runtime.url.clone())
        .map(|url| url.trim_end_matches('/').to_owned())
        .filter(|url| !url.is_empty())
}

/// The default release base, pinned to this Space's version.
fn default_release_base() -> String {
    format!(
        "{}/download/v{RELEASE_VERSION}",
        neha::build_info::release_base_url()
    )
}

/// Validates one custom release base and trims its trailing slashes.
fn normalize_release_base(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    let invalid = || {
        ApiError::invalid_argument(
            "release_base must be an http or https URL with no user name, password, query, or fragment",
        )
    };
    if trimmed.is_empty()
        || trimmed.len() > MAX_RELEASE_BASE_BYTES
        || trimmed.chars().any(char::is_control)
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(invalid());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    let base = trimmed.trim_end_matches('/');
    if base.is_empty() {
        return Err(invalid());
    }

    Ok(base.to_owned())
}

/// The official archive name for one architecture.
fn archive_name(arch: &str) -> String {
    format!("neha-v{RELEASE_VERSION}-linux-{arch}.tar.gz")
}

/// Builds the remote script that downloads, verifies, and extracts the release.
///
/// Every external value is single-quoted, so neither a mirror URL nor the home
/// directory can inject a command. The archive is checked against the digest
/// from its `.sha256` file before extraction; any failure removes the staging
/// directory, so an unverified archive is never installed or paired.
fn download_script(home: &str, stage: &str, release_base: &str, archive: &str) -> String {
    format!(
        r#"export HOME={home}
stage={stage}
archive={archive}
base={base}
rm -rf "$stage"
mkdir -p "$stage" || {{ echo 'cannot create the staging directory' >&2; exit 11; }}
trap 'code=$?; [ "$code" -eq 0 ] || rm -rf "$stage"' EXIT
cd "$stage" || exit 11
if command -v curl >/dev/null 2>&1; then
  fetch() {{ curl -fsSL --connect-timeout 15 --max-time 120 -o "$2" "$1"; }}
elif command -v wget >/dev/null 2>&1; then
  fetch() {{ wget -q -T 15 -O "$2" "$1"; }}
else
  echo 'the host has neither curl nor wget to download the release' >&2; exit 12
fi
fetch "$base/$archive" "$archive" || {{ echo 'cannot download the release archive' >&2; exit 13; }}
fetch "$base/$archive.sha256" "$archive.sha256" || {{ echo 'cannot download the release checksum' >&2; exit 13; }}
expected=$(head -n 1 "$archive.sha256" | tr -d '\r' | awk '{{print $1}}')
case "$expected" in
  ''|*[!0-9a-fA-F]*) echo 'the release checksum file is malformed' >&2; exit 14 ;;
esac
[ ${{#expected}} -eq 64 ] || {{ echo 'the release checksum file is malformed' >&2; exit 14; }}
printf '%s  %s\n' "$expected" "$archive" > verify.sha256
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum -c verify.sha256 || {{ echo 'the release archive does not match its SHA-256 checksum' >&2; exit 15; }}
elif command -v shasum >/dev/null 2>&1; then
  shasum -a 256 -c verify.sha256 || {{ echo 'the release archive does not match its SHA-256 checksum' >&2; exit 15; }}
else
  echo 'the host has neither sha256sum nor shasum to verify the release' >&2; exit 15
fi
tar -xzf "$archive" || {{ echo 'cannot extract the release archive' >&2; exit 16; }}
echo 'downloaded and verified'
"#,
        home = quote(home),
        stage = quote(stage),
        archive = quote(archive),
        base = quote(release_base),
    )
}

/// Builds the remote script that installs the extracted binary.
fn install_script(home: &str, stage: &str) -> String {
    format!(
        r#"export HOME={home}
stage={stage}
bin=''
for candidate in "$stage/neha" "$stage"/*/neha; do
  if [ -f "$candidate" ]; then bin="$candidate"; break; fi
done
if [ -z "$bin" ]; then
  echo 'the release archive holds no neha binary' >&2
  rm -rf "$stage"
  exit 21
fi
mkdir -p "$HOME/.local/bin" || {{ rm -rf "$stage"; echo 'cannot create ~/.local/bin' >&2; exit 22; }}
tmp="$HOME/.local/bin/.neha-new.$$"
if ! cp "$bin" "$tmp"; then rm -f "$tmp"; rm -rf "$stage"; echo 'cannot copy the neha binary' >&2; exit 23; fi
if ! chmod 0755 "$tmp"; then rm -f "$tmp"; rm -rf "$stage"; echo 'cannot make the neha binary executable' >&2; exit 24; fi
if ! mv -f "$tmp" "$HOME/.local/bin/neha"; then rm -f "$tmp"; rm -rf "$stage"; echo 'cannot install ~/.local/bin/neha' >&2; exit 25; fi
rm -rf "$stage"
echo 'installed the neha binary'
"#,
        home = quote(home),
        stage = quote(stage),
    )
}

/// Builds the one-line manual install script the fallback command names.
fn manual_install_script(release_base: &str, archive: &str) -> String {
    let archive_url = format!("{release_base}/{archive}");
    let checksum_url = format!("{archive_url}.sha256");
    format!(
        "set -e; d=$(mktemp -d); trap 'rm -rf \"$d\"' EXIT; cd \"$d\"; \
         if command -v curl >/dev/null 2>&1; then curl -fsSL {archive_url} -o {archive}; curl -fsSL {checksum_url} -o {archive}.sha256; \
         else wget -q -O {archive} {archive_url}; wget -q -O {archive}.sha256 {checksum_url}; fi; \
         expected=$(head -n 1 {archive}.sha256 | tr -d '\\r' | awk '{{print $1}}'); \
         printf '%s  %s\\n' \"$expected\" {archive} > check.sha256; \
         if command -v sha256sum >/dev/null 2>&1; then sha256sum -c check.sha256; else shasum -a 256 -c check.sha256; fi; \
         tar -xzf {archive}; mkdir -p \"$HOME/.local/bin\"; \
         bin=$(find . -maxdepth 2 -type f -name neha | head -n 1); \
         [ -n \"$bin\" ] || {{ echo 'the release archive holds no neha binary' >&2; exit 1; }}; \
         chmod 0755 \"$bin\" && mv \"$bin\" \"$HOME/.local/bin/neha\"; \
         echo 'installed ~/.local/bin/neha'",
        archive_url = quote(&archive_url),
        checksum_url = quote(&checksum_url),
        archive = quote(archive),
    )
}

/// Builds the manual fallback steps a failed job returns.
///
/// The steps never carry the pairing token: the person mints a fresh one from
/// the signed-in client's Add another computer view or `neha computer
/// pair-token`, so a token that was never redeemed cannot be recovered from a
/// failure answer.
fn manual_command(
    plan: &Plan,
    arch: Option<&str>,
    home: Option<&str>,
    local: Option<Id>,
) -> String {
    let host = if plan.host.contains(':') {
        format!("[{}]", plan.host)
    } else {
        plan.host.clone()
    };
    let target = format!("{}@{host}", plan.username);
    let ssh_target = quote(&target);
    let port = plan.port;
    let computer = plan.computer;
    let space = &plan.space_url;
    let neha = match home {
        Some(home) => quote(&home_path(home, ".local/bin/neha")),
        None => "\"$HOME/.local/bin/neha\"".to_owned(),
    };
    let mut lines = Vec::new();
    if let Some(local) = local {
        lines.push(format!(
            "The new Local Computer {local} was created; the SSH Computer {computer} was kept."
        ));
        lines.push(
            "If its daemon is not running, sign in to the server and bring it online by hand:"
                .to_owned(),
        );
        lines.push(format!("  ssh -t -p {port} {ssh_target}"));
        lines.push(format!(
            "  loginctl enable-linger {}   # keep the user service running after you log out",
            quote(&plan.username)
        ));
        lines.push(format!(
            "  {neha} computer service install --space {}",
            quote(space)
        ));
        lines.push(format!(
            "  # or run it in the foreground: {neha} computer run --space {}",
            quote(space)
        ));
        lines.push(
            "Then open the new Local Computer in Neha; remove the old SSH Computer yourself once it works."
                .to_owned(),
        );
        return lines.join("\n");
    }

    lines.push(format!(
        "The SSH Computer {computer} was kept. To finish the upgrade by hand:"
    ));
    match (arch, home) {
        (Some(arch), Some(_)) => {
            let archive = archive_name(arch);
            let script = manual_install_script(&plan.release_base, &archive);
            lines.push(format!(
                "1. Download, verify, and install Neha on the server ({target}, port {port}):"
            ));
            lines.push(format!("   ssh -p {port} {ssh_target} {}", quote(&script)));
        }
        _ => {
            lines.push(format!(
                "1. On the server ({target}, port {port}), download and verify the Neha release for version {RELEASE_VERSION}, then install the binary at ~/.local/bin/neha."
            ));
        }
    }
    lines.push(
        "2. Mint a one-time pairing token: in Neha open Settings → Personal Computers → Add a computer → Add another computer, or run `neha computer pair-token` from a signed-in CLI."
            .to_owned(),
    );
    lines.push(format!(
        "3. Pair the server and install its user service ({target}, port {port}):"
    ));
    lines.push(format!(
        "   ssh -t -p {port} {ssh_target} {}",
        quote(&format!(
            "{neha} computer pair --space {} --connect --install-service",
            quote(space)
        ))
    ));
    lines.push(
        "   Paste the token when prompted. If the user service cannot start from a non-login session, run `loginctl enable-linger <user>` on the server, then retry `neha computer service install --space <url>` or run `neha computer run --space <url>` in the foreground. If lingering needs an administrator, run `sudo loginctl enable-linger <user>` so the service keeps running after you log out."
            .to_owned(),
    );
    lines.join("\n")
}

/// Joins a home directory and a relative path without doubling the root slash.
fn home_path(home: &str, relative: &str) -> String {
    format!("{}/{relative}", home.trim_end_matches('/'))
}

/// Quotes one POSIX shell word.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Returns one command's first non-empty line, trimmed.
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// Returns a host-reported label that is safe to print in a sentence.
fn safe_label(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_owned()
    } else {
        cleaned
    }
}

/// Scrubs one remote command's output for a job's error sentence.
///
/// The pairing token, when one was issued, is removed before the shared error
/// scrubber strips control characters, URLs, paths, and secret-shaped values.
fn remote_detail(result: &ActionResult, token: Option<&str>) -> String {
    let mut text = result.output.text.clone();
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        text = text.replace(token, "[redacted]");
    }
    let scrubbed = scrub_error(&text);
    if scrubbed.chars().count() > MAX_REMOTE_DETAIL_CHARS {
        scrubbed.chars().take(MAX_REMOTE_DETAIL_CHARS).collect()
    } else {
        scrubbed
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_RELEASE_BASE_PREFIX, RELEASE_VERSION, archive_name, default_release_base,
        download_script, install_script, manual_command, normalize_release_base, quote,
    };

    #[test]
    fn the_default_release_base_is_pinned_to_this_version() {
        assert_eq!(
            default_release_base(),
            format!("{DEFAULT_RELEASE_BASE_PREFIX}/v{RELEASE_VERSION}")
        );
        assert_eq!(
            archive_name("x86_64"),
            format!("neha-v{RELEASE_VERSION}-linux-x86_64.tar.gz")
        );
        assert_eq!(
            archive_name("aarch64"),
            format!("neha-v{RELEASE_VERSION}-linux-aarch64.tar.gz")
        );
    }

    #[test]
    fn a_release_base_is_an_http_or_https_url_without_credentials() {
        assert_eq!(
            normalize_release_base("https://mirror.example.com/neha/releases/").unwrap(),
            "https://mirror.example.com/neha/releases"
        );
        assert_eq!(
            normalize_release_base("http://127.0.0.1:8080/releases").unwrap(),
            "http://127.0.0.1:8080/releases"
        );
        for bad in [
            "",
            "ftp://mirror.example.com/neha",
            "file:///tmp/releases",
            "https://user:secret@mirror.example.com/neha",
            "https://mirror.example.com/neha?token=x",
            "https://mirror.example.com/neha#frag",
            "https://mirror.example.com/neha\nrm -rf /",
            "https://mirror.example.com/ne ha",
        ] {
            assert!(normalize_release_base(bad).is_err(), "{bad:?} was accepted");
        }
        // A refusal never echoes a credential the URL carried.
        let error = normalize_release_base("https://user:secret@mirror.example.com/neha")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn the_remote_scripts_quote_every_external_value() {
        let script = download_script(
            "/home/it's me",
            "/home/it's me/.cache/neha-upgrade-x",
            "https://mirror.example.com/it's",
            "neha-v1-linux-x86_64.tar.gz",
        );
        assert!(
            script.contains("export HOME='/home/it'\\''s me'"),
            "{script}"
        );
        assert!(script.contains("base='https://mirror.example.com/it'\\''s'"));
        assert!(script.contains("sha256sum -c verify.sha256"), "{script}");
        assert!(
            script.contains("shasum -a 256 -c verify.sha256"),
            "{script}"
        );
        assert!(script.contains("curl -fsSL"), "{script}");
        assert!(script.contains("wget -q"), "{script}");

        let install = install_script("/home/ada", "/home/ada/.cache/neha-upgrade-x");
        assert!(install.contains("export HOME='/home/ada'"), "{install}");
        assert!(install.contains("chmod 0755"), "{install}");
        assert!(
            install.contains("mv -f \"$tmp\" \"$HOME/.local/bin/neha\""),
            "{install}"
        );
    }

    #[test]
    fn a_manual_fallback_names_the_install_and_pairing_steps_without_a_token() {
        let plan = plan_for_test();
        let text = manual_command(&plan, Some("x86_64"), Some("/home/ada"), None);
        assert!(
            text.contains("ssh -t -p 2222 'ada@example.com'"),
            "the interactive pairing command gets a TTY: {text}"
        );
        assert!(text.contains(&archive_name("x86_64")), "{text}");
        assert!(text.contains("sha256sum -c check.sha256"), "{text}");
        assert!(text.contains("Add another computer"), "{text}");
        assert!(text.contains("computer pair --space"), "{text}");
        assert!(text.contains("--connect --install-service"), "{text}");
        assert!(text.contains("loginctl enable-linger"), "{text}");
        assert!(
            !text.contains("--connect-stdin"),
            "the manual fallback prompts for a fresh token: {text}"
        );

        let paired = manual_command(
            &plan,
            Some("aarch64"),
            Some("/home/ada"),
            Some(neha::id::Id::new()),
        );
        assert!(paired.contains("was created"), "{paired}");
        assert!(paired.contains("computer service install"), "{paired}");
        assert!(paired.contains("loginctl enable-linger 'ada'"), "{paired}");

        let mut awkward = plan_for_test();
        awkward.host = "::1".to_owned();
        awkward.username = "it's".to_owned();
        let text = manual_command(&awkward, Some("x86_64"), Some("/home/ada"), None);
        assert!(
            text.contains("ssh -t -p 2222 'it'\\''s@[::1]'"),
            "an IPv6 host is bracketed and the target is quoted: {text}"
        );
    }

    #[test]
    fn one_shell_word_survives_a_quote() {
        assert_eq!(quote("plain"), "'plain'");
        assert_eq!(quote("it's"), "'it'\\''s'");
    }

    fn plan_for_test() -> super::Plan {
        super::Plan {
            computer: neha::id::Id::new(),
            owner: neha::id::Id::new(),
            name: "Build Box".to_owned(),
            host: "example.com".to_owned(),
            port: 2222,
            username: "ada".to_owned(),
            release_base: "https://github.com/suraciii/neha/releases/download/v1".to_owned(),
            space_url: "https://space.example.com".to_owned(),
        }
    }
}
