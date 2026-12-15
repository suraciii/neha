//! Leader election over a statically declared Kubernetes Lease.
//!
//! The Supervisor Deployment runs two replicas. Only the replica that holds the
//! `neha-supervisor-leader` Lease serves mutations; the Standby keeps its
//! Reflector cache warm and forwards HTTP requests to the Leader Pod. The Lease
//! is declared by the deployment manifests because Kubernetes RBAC cannot scope
//! `create` with `resourceNames`; this crate only reads and updates that one
//! object and never creates it.
//!
//! A local monotonic watchdog demotes a Leader that has not completed a Lease
//! renewal within the configured bound, even while an API request or another
//! operation is stuck. Every demotion cancels the generation's
//! `CancellationToken`, and every Kubernetes write checks [`LeaderRuntime::assert_live`]
//! first so a stale Leader stops issuing writes.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use k8s_openapi::api::coordination::v1::{Lease, LeaseSpec};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::MicroTime;
use k8s_openapi::jiff::Timestamp;
use kube::Client;
use kube::api::{Api, PostParams};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::error::Error;

/// The name of the statically declared leader Lease.
pub const LEADER_LEASE_NAME: &str = "neha-supervisor-leader";
/// The header a Standby adds when it forwards a request to the Leader.
pub const FORWARDED_HEADER: &str = "x-neha-supervisor-forwarded";
/// The value of [`FORWARDED_HEADER`].
pub const FORWARDED_VALUE: &str = "1";

/// A Leader identity parsed from `Lease.spec.holderIdentity`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LeaderTarget {
    identity: String,
    pod_id: String,
    addr: SocketAddr,
}

impl LeaderTarget {
    /// Parses `<pod_id>@<pod_ip>:<port>` and rejects malformed or unroutable addresses.
    fn parse(identity: &str) -> Option<Self> {
        let (pod_id, address) = identity.split_once('@')?;
        if pod_id.is_empty() || pod_id.chars().any(char::is_whitespace) {
            return None;
        }
        let addr = address.parse::<SocketAddr>().ok()?;
        if addr.port() == 0 || neha::cluster::is_unspecified_ip(addr.ip()) {
            return None;
        }
        Some(Self {
            identity: identity.to_owned(),
            pod_id: pod_id.to_owned(),
            addr,
        })
    }

    /// Returns the Leader Pod's reachable address.
    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the Leader Pod's name.
    pub(crate) fn pod_id(&self) -> &str {
        &self.pod_id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Standby,
    Leader,
}

struct LeaderState {
    role: Role,
    generation: u64,
    leader_ready: bool,
    current_leader: Option<LeaderTarget>,
    generation_token: Option<CancellationToken>,
}

impl Default for LeaderState {
    fn default() -> Self {
        Self {
            role: Role::Standby,
            generation: 0,
            leader_ready: false,
            current_leader: None,
            generation_token: None,
        }
    }
}

enum StandbyOutcome {
    Promoted(Instant),
    Standby,
    MissingLease,
}

enum ClaimOutcome {
    Claimed(Instant),
    Conflict,
    Unconfirmed,
}

enum RenewOutcome {
    Renewed(Instant),
    Lost(&'static str),
    Retry,
}

enum ReleaseOutcome {
    Released,
    Missing,
    TakenOver,
}

#[derive(Debug, thiserror::Error)]
enum LeaseError {
    #[error("the leader Lease request timed out")]
    Timeout,
    #[error("the leader Lease request failed: {0}")]
    Api(#[from] kube::Error),
}

/// Shared Leader election state for one Supervisor replica.
pub struct LeaderRuntime {
    enabled: bool,
    identity: String,
    lease: Api<Lease>,
    lease_ttl: Duration,
    renew_interval: Duration,
    watchdog: Duration,
    request_timeout: Duration,
    http: reqwest::Client,
    state: Mutex<LeaderState>,
    changed: Notify,
    draining: AtomicBool,
    shutdown: CancellationToken,
}

impl LeaderRuntime {
    pub(crate) fn new(client: Client, config: &Config) -> Self {
        let enabled = config.leader_election();
        let identity = if enabled {
            let pod_addr = config
                .pod_addr()
                .expect("leader election requires an advertised Pod address");
            format!("{}@{}", config.pod_id(), pod_addr)
        } else {
            String::new()
        };
        let lease_ttl = config.leader_lease_ttl();
        let request_timeout = config
            .leader_request_timeout()
            .min(lease_ttl / 3)
            .max(Duration::from_millis(1));
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            enabled,
            identity,
            lease: Api::namespaced(client, config.leader_namespace()),
            lease_ttl,
            renew_interval: config.leader_renew_interval(),
            watchdog: config.leader_watchdog(),
            request_timeout,
            http,
            state: Mutex::new(LeaderState::default()),
            changed: Notify::new(),
            draining: AtomicBool::new(false),
            shutdown: CancellationToken::new(),
        }
    }

    /// Returns whether this replica participates in Leader election.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Fails closed unless this replica is a ready Leader of a live generation.
    pub fn assert_live(&self) -> Result<(), Error> {
        if !self.enabled {
            return Ok(());
        }
        let state = self.state.lock().expect("Supervisor leader state");
        let live = state.role == Role::Leader
            && state.leader_ready
            && state
                .generation_token
                .as_ref()
                .is_some_and(|token| !token.is_cancelled());
        if live { Ok(()) } else { Err(Error::NotLeader) }
    }

    /// Returns whether this replica is a ready Leader.
    #[must_use]
    pub fn is_ready_leader(&self) -> bool {
        self.enabled && self.assert_live().is_ok()
    }

    fn is_leader(&self) -> bool {
        self.enabled && self.state.lock().expect("Supervisor leader state").role == Role::Leader
    }

    /// Returns the address of the current Leader when this replica is a Standby.
    pub(crate) fn forward_target(&self) -> Option<LeaderTarget> {
        if !self.enabled {
            return None;
        }
        let state = self.state.lock().expect("Supervisor leader state");
        if state.role == Role::Leader {
            return None;
        }
        state.current_leader.clone()
    }

    /// Returns the HTTP client a Standby uses to forward to the Leader.
    pub(crate) fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    /// Returns whether this replica is draining for shutdown.
    #[must_use]
    pub fn draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// Marks this replica as draining so `/readyz` fails and new requests are refused.
    pub fn begin_draining(&self) {
        self.draining.store(true, Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    pub(crate) fn generation_token(&self) -> Option<CancellationToken> {
        self.state
            .lock()
            .expect("Supervisor leader state")
            .generation_token
            .clone()
    }

    /// Sleeps until `deadline`, failing as soon as the current generation is lost.
    pub(crate) async fn wait_until_or_lost(
        &self,
        deadline: tokio::time::Instant,
    ) -> Result<(), Error> {
        match self.generation_token() {
            Some(token) => {
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline) => self.assert_live(),
                    _ = token.cancelled() => Err(Error::NotLeader),
                }
            }
            None => {
                tokio::time::sleep_until(deadline).await;
                self.assert_live()
            }
        }
    }

    /// Marks a promoted generation ready after its Reflector resync completed.
    pub(crate) fn mark_ready(&self, generation: u64) -> bool {
        let mut state = self.state.lock().expect("Supervisor leader state");
        if self.shutdown.is_cancelled() || self.draining.load(Ordering::SeqCst) {
            return false;
        }
        if state.role != Role::Leader || state.generation != generation {
            return false;
        }
        let still_live = state
            .generation_token
            .as_ref()
            .is_some_and(|token| !token.is_cancelled());
        if !still_live {
            return false;
        }
        state.leader_ready = true;
        drop(state);
        self.changed.notify_waiters();
        true
    }

    /// Waits for a Leader generation newer than `after_generation`.
    ///
    /// Returns `None` when this replica is shutting down.
    pub(crate) async fn wait_for_promotion(
        &self,
        after_generation: u64,
    ) -> Option<(u64, CancellationToken)> {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.shutdown.is_cancelled() {
                return None;
            }
            if let Some(promotion) = self.promotion_after(after_generation) {
                return Some(promotion);
            }
            tokio::select! {
                _ = &mut notified => {}
                _ = self.shutdown.cancelled() => return None,
            }
        }
    }

    fn promotion_after(&self, after_generation: u64) -> Option<(u64, CancellationToken)> {
        let state = self.state.lock().expect("Supervisor leader state");
        if self.shutdown.is_cancelled()
            || state.role != Role::Leader
            || state.generation <= after_generation
        {
            return None;
        }
        state
            .generation_token
            .clone()
            .map(|token| (state.generation, token))
    }

    fn promote(&self) {
        let generation = {
            let mut state = self.state.lock().expect("Supervisor leader state");
            state.generation += 1;
            state.role = Role::Leader;
            state.leader_ready = false;
            state.current_leader = None;
            state.generation_token = Some(CancellationToken::new());
            state.generation
        };
        self.changed.notify_waiters();
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.leader_elected",
            generation,
            "Supervisor acquired the leader Lease"
        );
    }

    fn step_down(&self) -> Option<(u64, Option<CancellationToken>)> {
        let mut state = self.state.lock().expect("Supervisor leader state");
        if state.role != Role::Leader {
            return None;
        }
        state.role = Role::Standby;
        state.leader_ready = false;
        state.current_leader = None;
        Some((state.generation, state.generation_token.take()))
    }

    fn finish_step_down(&self, token: Option<CancellationToken>) {
        if let Some(token) = token {
            token.cancel();
        }
        self.changed.notify_waiters();
    }

    fn demote(&self, reason: &'static str) -> Option<u64> {
        let (generation, token) = self.step_down()?;
        self.finish_step_down(token);
        tracing::warn!(
            target: "neha::supervisor",
            event = "supervisor.leader_lost",
            reason,
            generation,
            "Supervisor lost the leader Lease"
        );
        Some(generation)
    }

    fn set_current_leader(&self, target: Option<LeaderTarget>) {
        let changed = {
            let mut state = self.state.lock().expect("Supervisor leader state");
            if state.role == Role::Leader || state.current_leader == target {
                return;
            }
            state.current_leader = target;
            true
        };
        if changed {
            self.changed.notify_waiters();
        }
    }

    /// Spawns the election, renewal, and watchdog loop.
    pub(crate) fn start_election(self: &Arc<Self>) -> JoinHandle<()> {
        let runtime = Arc::clone(self);
        tokio::spawn(async move { runtime.run_election().await })
    }

    fn lease_duration_seconds(&self) -> i32 {
        let seconds = self.lease_ttl.as_secs().max(1);
        i32::try_from(seconds).unwrap_or(i32::MAX)
    }

    async fn run_election(self: Arc<Self>) {
        let mut last_success: Option<Instant> = None;
        let mut missing_logged = false;
        let mut failure_logged = false;
        while !self.shutdown.is_cancelled() {
            if !self.is_leader() {
                let outcome = tokio::select! {
                    _ = self.shutdown.cancelled() => break,
                    outcome = self.standby_step() => outcome,
                };
                match outcome {
                    Ok(StandbyOutcome::Promoted(confirmed_at)) => {
                        last_success = Some(confirmed_at);
                        missing_logged = false;
                        failure_logged = false;
                        continue;
                    }
                    Ok(StandbyOutcome::Standby) => {
                        missing_logged = false;
                        failure_logged = false;
                    }
                    Ok(StandbyOutcome::MissingLease) => {
                        self.set_current_leader(None);
                        if !missing_logged {
                            missing_logged = true;
                            tracing::warn!(
                                target: "neha::supervisor",
                                event = "supervisor.leader_lease_missing",
                                lease = LEADER_LEASE_NAME,
                                "the leader Lease does not exist; retrying without creating it"
                            );
                        }
                    }
                    Err(error) => {
                        if !failure_logged {
                            failure_logged = true;
                            tracing::warn!(
                                target: "neha::supervisor",
                                event = "supervisor.leader_lease_failed",
                                error = %error,
                                "the leader Lease could not be read"
                            );
                        }
                    }
                }
                if !self.sleep_or_shutdown(self.renew_interval).await {
                    break;
                }
                continue;
            }

            let Some(success) = last_success else {
                last_success = Some(Instant::now());
                continue;
            };
            let now = Instant::now();
            let watchdog_deadline = success + self.watchdog;
            if now >= watchdog_deadline {
                self.demote("the local watchdog expired before a successful renewal");
                last_success = None;
                continue;
            }
            let next_renew = success + self.renew_interval;
            if now < next_renew {
                let wake = next_renew.min(watchdog_deadline);
                if !self.sleep_until_or_shutdown(wake).await {
                    break;
                }
                continue;
            }
            let remaining = watchdog_deadline.saturating_duration_since(now);
            let attempt = tokio::select! {
                _ = self.shutdown.cancelled() => break,
                result = tokio::time::timeout(remaining, self.renew_once()) => result,
            };
            match attempt {
                Ok(Ok(RenewOutcome::Renewed(confirmed_at))) => {
                    last_success = Some(confirmed_at);
                    failure_logged = false;
                }
                Ok(Ok(RenewOutcome::Lost(reason))) => {
                    self.demote(reason);
                    last_success = None;
                }
                Ok(Ok(RenewOutcome::Retry)) => {
                    if !self.wait_after_failed_renewal(success).await {
                        break;
                    }
                }
                Ok(Err(error)) => {
                    if !failure_logged {
                        failure_logged = true;
                        tracing::warn!(
                            target: "neha::supervisor",
                            event = "supervisor.leader_renew_failed",
                            error = %error,
                            "the leader Lease renewal failed; the watchdog governs demotion"
                        );
                    }
                    if !self.wait_after_failed_renewal(success).await {
                        break;
                    }
                }
                Err(_) => {
                    self.demote("the local watchdog expired before a successful renewal");
                    last_success = None;
                }
            }
        }
    }

    /// Waits after a failed renewal, demoting if the watchdog bound already expired.
    ///
    /// Returns `false` when shutdown started.
    async fn wait_after_failed_renewal(&self, last_success: Instant) -> bool {
        let watchdog_deadline = last_success + self.watchdog;
        let now = Instant::now();
        if now >= watchdog_deadline {
            self.demote("the local watchdog expired before a successful renewal");
            return true;
        }
        let wait = self
            .renew_interval
            .min(watchdog_deadline.saturating_duration_since(now));
        self.sleep_or_shutdown(wait).await
    }

    async fn sleep_or_shutdown(&self, duration: Duration) -> bool {
        tokio::select! {
            _ = tokio::time::sleep(duration) => true,
            _ = self.shutdown.cancelled() => false,
        }
    }

    async fn sleep_until_or_shutdown(&self, deadline: Instant) -> bool {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => true,
            _ = self.shutdown.cancelled() => false,
        }
    }

    async fn lease_get(&self) -> Result<Option<Lease>, LeaseError> {
        tokio::time::timeout(self.request_timeout, self.lease.get_opt(LEADER_LEASE_NAME))
            .await
            .map_err(|_| LeaseError::Timeout)?
            .map_err(LeaseError::Api)
    }

    async fn lease_put(&self, lease: &Lease) -> Result<Lease, LeaseError> {
        tokio::time::timeout(
            self.request_timeout,
            self.lease
                .replace(LEADER_LEASE_NAME, &PostParams::default(), lease),
        )
        .await
        .map_err(|_| LeaseError::Timeout)?
        .map_err(LeaseError::Api)
    }

    async fn standby_step(&self) -> Result<StandbyOutcome, LeaseError> {
        let Some(lease) = self.lease_get().await? else {
            return Ok(StandbyOutcome::MissingLease);
        };
        let spec = lease.spec.as_ref();
        let holder = spec.and_then(|spec| spec.holder_identity.as_deref());
        if holder == Some(self.identity.as_str()) {
            // A previous generation or a restarted process still owns the
            // Lease. Refresh it with a bounded CAS write and confirmation
            // before promoting so a stale renewTime is never adopted.
            return match self.renew_once().await? {
                RenewOutcome::Renewed(confirmed_at) => {
                    self.promote();
                    Ok(StandbyOutcome::Promoted(confirmed_at))
                }
                RenewOutcome::Lost(_) | RenewOutcome::Retry => Ok(StandbyOutcome::Standby),
            };
        }
        let now = Timestamp::now();
        let available =
            holder.is_none() || spec.is_none_or(|spec| lease_expired(spec, now, self.lease_ttl));
        if available {
            return match self.claim_lease(&lease).await? {
                ClaimOutcome::Claimed(confirmed_at) => {
                    self.promote();
                    Ok(StandbyOutcome::Promoted(confirmed_at))
                }
                ClaimOutcome::Conflict | ClaimOutcome::Unconfirmed => {
                    self.set_current_leader(None);
                    Ok(StandbyOutcome::Standby)
                }
            };
        }
        let target = holder
            .and_then(LeaderTarget::parse)
            .filter(|target| target.identity != self.identity);
        if target.is_none() {
            self.set_current_leader(None);
            return Ok(StandbyOutcome::Standby);
        }
        self.set_current_leader(target);
        Ok(StandbyOutcome::Standby)
    }

    async fn claim_lease(&self, current: &Lease) -> Result<ClaimOutcome, LeaseError> {
        // The watchdog bounds the whole promotion attempt, not only the gap
        // after the RPCs return, so a slow claim cannot stretch the Lease's
        // safety margin past its expiry.
        let attempt_started = Instant::now();
        let now = Timestamp::now();
        let previous = current.spec.clone().unwrap_or_default();
        let mut next = current.clone();
        next.spec = Some(LeaseSpec {
            acquire_time: Some(MicroTime(now)),
            holder_identity: Some(self.identity.clone()),
            lease_duration_seconds: Some(self.lease_duration_seconds()),
            lease_transitions: Some(previous.lease_transitions.unwrap_or(0).saturating_add(1)),
            renew_time: Some(MicroTime(now)),
            ..previous
        });
        let claimed = match self.lease_put(&next).await {
            Ok(lease) => lease,
            Err(error) if is_conflict(&error) => return Ok(ClaimOutcome::Conflict),
            Err(error) => return Err(error),
        };
        if !lease_has_live_holder(&claimed, &self.identity, self.lease_ttl) {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.leader_claim_unconfirmed",
                reason = "returned_lease_not_live",
                "the claimed Lease response is not a live self-held Lease; not promoting"
            );
            return Ok(ClaimOutcome::Unconfirmed);
        }
        match self.lease_get().await {
            Ok(Some(confirmed))
                if lease_has_live_holder(&confirmed, &self.identity, self.lease_ttl) =>
            {
                if attempt_started.elapsed() >= self.watchdog {
                    tracing::warn!(
                        target: "neha::supervisor",
                        event = "supervisor.leader_claim_unconfirmed",
                        reason = "watchdog_exceeded",
                        "the lease claim exceeded the watchdog budget; not promoting"
                    );
                    return Ok(ClaimOutcome::Unconfirmed);
                }
                Ok(ClaimOutcome::Claimed(attempt_started))
            }
            Ok(_) => {
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.leader_claim_unconfirmed",
                    reason = "holder_changed_or_expired",
                    "the claimed Lease is no longer a live self-held Lease; not promoting"
                );
                Ok(ClaimOutcome::Unconfirmed)
            }
            Err(error) => Err(error),
        }
    }

    async fn renew_once(&self) -> Result<RenewOutcome, LeaseError> {
        // The watchdog bounds the whole renewal attempt, so the confirmed
        // renewal time recorded by the caller cannot be delayed by RPC latency.
        let attempt_started = Instant::now();
        let Some(current) = self.lease_get().await? else {
            return Ok(RenewOutcome::Lost("the leader Lease disappeared"));
        };
        let holder = current
            .spec
            .as_ref()
            .and_then(|spec| spec.holder_identity.as_deref());
        if holder != Some(self.identity.as_str()) {
            return Ok(RenewOutcome::Lost("the leader Lease has another holder"));
        }
        let previous = current.spec.clone().unwrap_or_default();
        let now = Timestamp::now();
        let mut next = current.clone();
        next.spec = Some(LeaseSpec {
            acquire_time: previous.acquire_time.clone().or(Some(MicroTime(now))),
            holder_identity: Some(self.identity.clone()),
            lease_duration_seconds: Some(self.lease_duration_seconds()),
            lease_transitions: previous.lease_transitions,
            renew_time: Some(MicroTime(now)),
            ..previous
        });
        let renewed = match self.lease_put(&next).await {
            Ok(lease) => lease,
            Err(error) if is_conflict(&error) => {
                return match self.lease_get().await? {
                    Some(latest) if lease_holder_is(&latest, &self.identity) => {
                        Ok(RenewOutcome::Retry)
                    }
                    _ => Ok(RenewOutcome::Lost("the leader Lease was taken over")),
                };
            }
            Err(error) => return Err(error),
        };
        if !lease_has_live_holder(&renewed, &self.identity, self.lease_ttl) {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.leader_renew_unconfirmed",
                reason = "returned_lease_not_live",
                "the renewed Lease response is not a live self-held Lease; demoting"
            );
            return Ok(RenewOutcome::Lost(
                "the renewed Lease response was not a live self-held Lease",
            ));
        }
        match self.lease_get().await {
            Ok(Some(confirmed))
                if lease_has_live_holder(&confirmed, &self.identity, self.lease_ttl) =>
            {
                if attempt_started.elapsed() >= self.watchdog {
                    tracing::warn!(
                        target: "neha::supervisor",
                        event = "supervisor.leader_renew_unconfirmed",
                        reason = "watchdog_exceeded",
                        "the lease renewal exceeded the watchdog budget; demoting"
                    );
                    return Ok(RenewOutcome::Lost(
                        "the lease renewal exceeded the watchdog budget",
                    ));
                }
                Ok(RenewOutcome::Renewed(attempt_started))
            }
            Ok(Some(confirmed)) if lease_holder_is(&confirmed, &self.identity) => {
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.leader_renew_unconfirmed",
                    reason = "confirmed_lease_expired",
                    "the renewed Lease expired before confirmation; demoting"
                );
                Ok(RenewOutcome::Lost(
                    "the renewed Lease expired before confirmation",
                ))
            }
            Ok(Some(_)) => Ok(RenewOutcome::Lost("the leader Lease was taken over")),
            Ok(None) => Ok(RenewOutcome::Lost(
                "the leader Lease disappeared after renewal",
            )),
            Err(error) => Err(error),
        }
    }

    /// Stops the election loop; used together with [`LeaderTasks::shutdown`].
    fn stop(&self) {
        self.shutdown.cancel();
        self.changed.notify_waiters();
    }

    /// Retires the current generation for shutdown and returns its number.
    ///
    /// The generation token is cancelled first so every in-flight write stops
    /// before shutdown aborts leader work or releases the Lease. Returns `0`
    /// when this replica holds no generation.
    fn demote_for_shutdown(&self) -> u64 {
        let Some((generation, token)) = self.step_down() else {
            return 0;
        };
        self.finish_step_down(token);
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.leader_demoted_for_shutdown",
            generation,
            "Supervisor demoted its leader generation for shutdown"
        );
        generation
    }

    /// Releases the Lease for a generation already retired by
    /// [`Self::demote_for_shutdown`].
    pub(crate) async fn release_lease_with_generation(&self, generation: u64) {
        if !self.enabled {
            return;
        }
        let timeout = self.watchdog.max(Duration::from_secs(1));
        match tokio::time::timeout(timeout, self.release_lease_loop()).await {
            Ok(Ok(ReleaseOutcome::Released)) => tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.leader_released",
                generation,
                "Supervisor released the leader Lease"
            ),
            Ok(Ok(ReleaseOutcome::Missing)) => tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.leader_release_missing",
                generation,
                "the leader Lease is already gone; release skipped"
            ),
            Ok(Ok(ReleaseOutcome::TakenOver)) => tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.leader_release_taken_over",
                generation,
                "the leader Lease is already held by another Supervisor; release skipped"
            ),
            Ok(Err(error)) => tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.leader_release_failed",
                generation,
                error = %error,
                "the leader Lease could not be released; its TTL remains the fallback"
            ),
            Err(_) => tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.leader_release_timed_out",
                generation,
                "the leader Lease release timed out; its TTL remains the fallback"
            ),
        }
    }

    /// Demotes and releases the Lease with an empty holder identity.
    pub async fn release_lease(&self) {
        if !self.enabled {
            return;
        }
        let generation = self.demote_for_shutdown();
        self.release_lease_with_generation(generation).await;
    }

    /// Releases the Lease, retrying a CAS conflict after re-reading the holder.
    async fn release_lease_loop(&self) -> Result<ReleaseOutcome, LeaseError> {
        loop {
            let Some(current) = self.lease_get().await? else {
                return Ok(ReleaseOutcome::Missing);
            };
            if !lease_holder_is(&current, &self.identity) {
                return Ok(ReleaseOutcome::TakenOver);
            }
            let previous = current.spec.clone().unwrap_or_default();
            let mut next = current.clone();
            next.spec = Some(LeaseSpec {
                holder_identity: None,
                renew_time: Some(MicroTime(Timestamp::now())),
                lease_duration_seconds: Some(self.lease_duration_seconds()),
                lease_transitions: previous.lease_transitions,
                ..previous
            });
            match self.lease_put(&next).await {
                Ok(_) => return Ok(ReleaseOutcome::Released),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

/// Background tasks started by [`crate::Supervisor::start_leader`].
pub struct LeaderTasks {
    election: JoinHandle<()>,
    coordinator: JoinHandle<()>,
}

impl LeaderTasks {
    pub(crate) fn new(election: JoinHandle<()>, coordinator: JoinHandle<()>) -> Self {
        Self {
            election,
            coordinator,
        }
    }

    /// Stops election, retires the held generation, stops the leader work
    /// loop, and only then releases the Lease.
    ///
    /// The coordinator must be fully exited before the Lease is released so a
    /// Standby cannot acquire the Lease while the old generation's work is
    /// still running.
    pub async fn shutdown(self, leader: &LeaderRuntime) {
        leader.stop();
        let _ = self.election.await;
        let generation = leader.demote_for_shutdown();
        self.coordinator.abort();
        let _ = self.coordinator.await;
        leader.release_lease_with_generation(generation).await;
    }
}

/// Returns whether the Lease's last renewal is older than its duration.
fn lease_expired(spec: &LeaseSpec, now: Timestamp, fallback: Duration) -> bool {
    let Some(renew) = spec.renew_time.as_ref() else {
        return true;
    };
    let duration = spec
        .lease_duration_seconds
        .filter(|seconds| *seconds > 0)
        .and_then(|seconds| u64::try_from(seconds).ok())
        .map_or(fallback, Duration::from_secs);
    let renew_nanos =
        i128::from(renew.0.as_second()) * 1_000_000_000 + i128::from(renew.0.subsec_nanosecond());
    let now_nanos =
        i128::from(now.as_second()) * 1_000_000_000 + i128::from(now.subsec_nanosecond());
    now_nanos >= renew_nanos + i128::try_from(duration.as_nanos()).unwrap_or(i128::MAX)
}

fn lease_holder_is(lease: &Lease, identity: &str) -> bool {
    lease
        .spec
        .as_ref()
        .and_then(|spec| spec.holder_identity.as_deref())
        == Some(identity)
}

fn lease_has_live_holder(lease: &Lease, identity: &str, fallback: Duration) -> bool {
    let Some(spec) = lease.spec.as_ref() else {
        return false;
    };
    lease_holder_is(lease, identity) && !lease_expired(spec, Timestamp::now(), fallback)
}

fn is_conflict(error: &LeaseError) -> bool {
    matches!(error, LeaseError::Api(kube::Error::Api(response)) if response.code == 409)
}

#[cfg(test)]
impl LeaderRuntime {
    /// Marks this enabled runtime as a ready Leader for handler tests.
    pub(crate) fn test_mark_ready_leader(&self) {
        self.promote();
        let generation = self
            .state
            .lock()
            .expect("Supervisor leader state")
            .generation;
        assert!(
            self.mark_ready(generation),
            "the test Leader must become ready"
        );
    }

    /// Points this Standby at a Leader target for forwarding tests.
    pub(crate) fn test_set_standby_leader(&self, identity: &str) {
        self.set_current_leader(LeaderTarget::parse(identity));
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use http_body_util::BodyExt as _;
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
    use serde_json::{Value, json};
    use tower::service_fn;
    use tracing_subscriber::layer::SubscriberExt as _;

    use super::*;

    const IDENTITY: &str = "supervisor-a@127.0.0.1:8787";

    fn json_response(status: StatusCode, body: Value) -> axum::http::Response<Body> {
        axum::http::Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::to_vec(&body).expect("JSON response"),
            ))
            .expect("response builder")
    }

    type PutHook = Arc<dyn Fn(&Value) + Send + Sync>;

    struct MockLeaseState {
        lease: Value,
        next_resource_version: u64,
        get_delay: Duration,
        put_delay: Duration,
        on_put: Option<PutHook>,
        put_bodies: Vec<Value>,
    }

    /// A minimal Kubernetes Lease endpoint injected through `tower`.
    struct MockLeaseApi {
        state: Arc<Mutex<MockLeaseState>>,
    }

    impl MockLeaseApi {
        fn new(lease: Lease) -> Self {
            Self {
                state: Arc::new(Mutex::new(MockLeaseState {
                    lease: serde_json::to_value(lease).expect("a Lease serializes"),
                    next_resource_version: 2,
                    get_delay: Duration::ZERO,
                    put_delay: Duration::ZERO,
                    on_put: None,
                    put_bodies: Vec::new(),
                })),
            }
        }

        fn set_delays(&self, get_delay: Duration, put_delay: Duration) {
            let mut state = self.state.lock().expect("mock Lease state");
            state.get_delay = get_delay;
            state.put_delay = put_delay;
        }

        fn set_on_put(&self, hook: impl Fn(&Value) + Send + Sync + 'static) {
            self.state.lock().expect("mock Lease state").on_put = Some(Arc::new(hook));
        }

        fn puts(&self) -> Vec<Value> {
            self.state
                .lock()
                .expect("mock Lease state")
                .put_bodies
                .clone()
        }

        fn client(&self) -> Client {
            let state = Arc::clone(&self.state);
            let service = service_fn(move |request: Request<kube::client::Body>| {
                let state = Arc::clone(&state);
                async move {
                    let (parts, body) = request.into_parts();
                    let bytes = body.collect().await.expect("request body").to_bytes();
                    let response = match parts.method {
                        Method::GET => {
                            let delay = state.lock().expect("mock Lease state").get_delay;
                            tokio::time::sleep(delay).await;
                            let lease = state.lock().expect("mock Lease state").lease.clone();
                            json_response(StatusCode::OK, lease)
                        }
                        Method::PUT => {
                            let delay = state.lock().expect("mock Lease state").put_delay;
                            tokio::time::sleep(delay).await;
                            let mut lease: Value =
                                serde_json::from_slice(&bytes).expect("a Lease JSON body");
                            let (hook, resource_version) = {
                                let mut state = state.lock().expect("mock Lease state");
                                let resource_version = state.next_resource_version;
                                state.next_resource_version += 1;
                                (state.on_put.clone(), resource_version)
                            };
                            lease["metadata"]["resourceVersion"] =
                                json!(resource_version.to_string());
                            if let Some(hook) = &hook {
                                hook(&lease);
                            }
                            let mut state = state.lock().expect("mock Lease state");
                            state.lease = lease.clone();
                            state.put_bodies.push(lease.clone());
                            json_response(StatusCode::OK, lease)
                        }
                        _ => json_response(StatusCode::METHOD_NOT_ALLOWED, json!({})),
                    };
                    Ok::<_, std::convert::Infallible>(response)
                }
            });
            Client::new(service, "neha-workers")
        }
    }

    fn leader_config(watchdog: Duration, request_timeout: Duration) -> Config {
        Config::new("neha-workers", "token")
            .with_leader_election(
                "supervisor-a",
                "127.0.0.1:8787".parse().expect("a Pod address"),
            )
            .with_leader_timing(Duration::from_secs(15), Duration::from_millis(50), watchdog)
            .with_leader_request_timeout(request_timeout)
    }

    fn lease_with_holder(holder: Option<&str>) -> Lease {
        Lease {
            metadata: ObjectMeta {
                name: Some(LEADER_LEASE_NAME.to_owned()),
                namespace: Some("neha-system".to_owned()),
                resource_version: Some("1".to_owned()),
                uid: Some("uid-1".to_owned()),
                ..ObjectMeta::default()
            },
            spec: Some(LeaseSpec {
                acquire_time: Some(MicroTime(Timestamp::now())),
                holder_identity: holder.map(str::to_owned),
                lease_duration_seconds: Some(15),
                lease_transitions: Some(0),
                renew_time: Some(MicroTime(Timestamp::now())),
                ..LeaseSpec::default()
            }),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_claim_past_the_watchdog_does_not_promote() {
        let api = MockLeaseApi::new(lease_with_holder(None));
        api.set_delays(Duration::from_millis(80), Duration::from_millis(80));
        let leader = LeaderRuntime::new(
            api.client(),
            &leader_config(Duration::from_millis(120), Duration::from_millis(500)),
        );
        let outcome = leader
            .claim_lease(&lease_with_holder(None))
            .await
            .expect("the claim result");
        assert!(
            matches!(outcome, ClaimOutcome::Unconfirmed),
            "a claim whose RPCs exceed the watchdog budget must not promote"
        );
        assert_eq!(api.puts().len(), 1, "the claim was still attempted");
    }

    #[tokio::test(start_paused = true)]
    async fn a_confirmed_claim_anchors_the_watchdog_at_the_attempt_start() {
        let api = MockLeaseApi::new(lease_with_holder(None));
        api.set_delays(Duration::from_millis(20), Duration::from_millis(30));
        let leader = LeaderRuntime::new(
            api.client(),
            &leader_config(Duration::from_millis(200), Duration::from_millis(500)),
        );
        let outcome = leader
            .claim_lease(&lease_with_holder(None))
            .await
            .expect("the claim result");
        let ClaimOutcome::Claimed(confirmed_at) = outcome else {
            panic!("a claim within the watchdog budget must be confirmed");
        };
        assert!(
            confirmed_at.elapsed() >= Duration::from_millis(50),
            "the confirmed instant must predate the claim RPCs"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_renewal_past_the_watchdog_loses_the_lease() {
        let api = MockLeaseApi::new(lease_with_holder(Some(IDENTITY)));
        api.set_delays(Duration::from_millis(50), Duration::from_millis(60));
        let leader = LeaderRuntime::new(
            api.client(),
            &leader_config(Duration::from_millis(120), Duration::from_millis(500)),
        );
        let outcome = leader.renew_once().await.expect("the renewal result");
        assert!(
            matches!(
                outcome,
                RenewOutcome::Lost("the lease renewal exceeded the watchdog budget")
            ),
            "a renewal whose RPCs exceed the watchdog budget must lose the Lease"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_confirmed_renewal_anchors_the_watchdog_at_the_attempt_start() {
        let api = MockLeaseApi::new(lease_with_holder(Some(IDENTITY)));
        api.set_delays(Duration::from_millis(20), Duration::from_millis(20));
        let leader = LeaderRuntime::new(
            api.client(),
            &leader_config(Duration::from_millis(200), Duration::from_millis(500)),
        );
        let outcome = leader.renew_once().await.expect("the renewal result");
        let RenewOutcome::Renewed(confirmed_at) = outcome else {
            panic!("a renewal within the watchdog budget must succeed");
        };
        assert!(
            confirmed_at.elapsed() >= Duration::from_millis(60),
            "the confirmed instant must predate the renewal RPCs"
        );
    }

    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for SharedBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log buffer").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct ExitOnDrop(Arc<AtomicBool>);

    impl Drop for ExitOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn shutdown_exits_election_and_coordinator_before_releasing_the_lease() {
        let election_exited = Arc::new(AtomicBool::new(false));
        let coordinator_exited = Arc::new(AtomicBool::new(false));
        let observations = Arc::new(Mutex::new(Vec::new()));
        let api = MockLeaseApi::new(lease_with_holder(Some(IDENTITY)));
        let hook_election = Arc::clone(&election_exited);
        let hook_coordinator = Arc::clone(&coordinator_exited);
        let hook_observations = Arc::clone(&observations);
        api.set_on_put(move |_lease| {
            hook_observations
                .lock()
                .expect("shutdown observations")
                .push((
                    hook_election.load(Ordering::SeqCst),
                    hook_coordinator.load(Ordering::SeqCst),
                ));
        });
        let buffer = SharedBuffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::registry().with(
            json_subscriber::fmt::layer()
                .with_current_span(false)
                .with_span_list(false)
                .flatten_event(true)
                .with_writer(move || writer.clone()),
        );
        let _guard = tracing::subscriber::set_default(subscriber);
        let leader = LeaderRuntime::new(
            api.client(),
            &leader_config(Duration::from_secs(1), Duration::from_millis(250)),
        );
        leader.test_mark_ready_leader();
        let shutdown_token = leader.shutdown.clone();
        let task_election_exited = Arc::clone(&election_exited);
        let election = tokio::spawn(async move {
            shutdown_token.cancelled().await;
            task_election_exited.store(true, Ordering::SeqCst);
        });
        let task_coordinator_exited = Arc::clone(&coordinator_exited);
        let coordinator = tokio::spawn(async move {
            let _exited = ExitOnDrop(task_coordinator_exited);
            std::future::pending::<()>().await;
        });
        let tasks = LeaderTasks::new(election, coordinator);
        tasks.shutdown(&leader).await;
        drop(_guard);

        assert!(!leader.is_ready_leader());
        let puts = api.puts();
        assert_eq!(puts.len(), 1, "shutdown releases the Lease exactly once");
        assert_eq!(
            puts[0]["spec"]["holderIdentity"],
            Value::Null,
            "the release clears the holder identity"
        );
        assert_eq!(
            *observations.lock().expect("shutdown observations"),
            vec![(true, true)],
            "election and coordinator must exit before the release PUT"
        );
        let logs =
            String::from_utf8(buffer.0.lock().expect("log buffer").clone()).expect("UTF-8 logs");
        let events: Vec<Value> = logs
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let demoted = events
            .iter()
            .find(|event| event["event"] == json!("supervisor.leader_demoted_for_shutdown"))
            .expect("a demotion log");
        assert_eq!(demoted["generation"], json!(1));
        let released = events
            .iter()
            .find(|event| event["event"] == json!("supervisor.leader_released"))
            .expect("a release log");
        assert_eq!(released["generation"], json!(1));
    }

    #[test]
    fn a_holder_identity_round_trips_its_pod_address() {
        let target = LeaderTarget::parse("supervisor-0@10.0.0.7:8787").expect("a valid identity");
        assert_eq!(target.pod_id, "supervisor-0");
        assert_eq!(target.addr, "10.0.0.7:8787".parse().expect("address"));
        assert_eq!(target.identity, "supervisor-0@10.0.0.7:8787");
        assert!(LeaderTarget::parse("supervisor-0@0.0.0.0:8787").is_none());
        assert!(LeaderTarget::parse("supervisor-0@[::]:8787").is_none());
        assert!(LeaderTarget::parse("supervisor-0@10.0.0.7:0").is_none());
        assert!(LeaderTarget::parse("supervisor-0").is_none());
        assert!(LeaderTarget::parse("@10.0.0.7:8787").is_none());
    }

    #[test]
    fn a_lease_expires_only_after_its_renewal_window() {
        let now = Timestamp::now();
        let spec = LeaseSpec {
            renew_time: Some(MicroTime(now)),
            lease_duration_seconds: Some(15),
            ..LeaseSpec::default()
        };
        assert!(!lease_expired(&spec, now, Duration::from_secs(15)));
        let later = Timestamp::try_from(std::time::SystemTime::now() + Duration::from_secs(16))
            .expect("a future timestamp");
        assert!(lease_expired(&spec, later, Duration::from_secs(15)));
        let missing_renew = LeaseSpec {
            renew_time: None,
            lease_duration_seconds: Some(15),
            ..LeaseSpec::default()
        };
        assert!(lease_expired(&missing_renew, now, Duration::from_secs(15)));
    }
}
