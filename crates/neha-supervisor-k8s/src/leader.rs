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
    Promoted,
    Standby,
    MissingLease,
}

enum ClaimOutcome {
    Claimed,
    Conflict,
}

enum RenewOutcome {
    Renewed,
    Lost(&'static str),
    Retry,
}

/// Shared Leader election state for one Supervisor replica.
pub struct LeaderRuntime {
    enabled: bool,
    identity: String,
    lease: Api<Lease>,
    lease_ttl: Duration,
    renew_interval: Duration,
    watchdog: Duration,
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
            lease_ttl: config.leader_lease_ttl(),
            renew_interval: config.leader_renew_interval(),
            watchdog: config.leader_watchdog(),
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
                    Ok(StandbyOutcome::Promoted) => {
                        last_success = Some(Instant::now());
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
                Ok(Ok(RenewOutcome::Renewed)) => {
                    last_success = Some(Instant::now());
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

    async fn standby_step(&self) -> Result<StandbyOutcome, kube::Error> {
        let Some(lease) = self.lease.get_opt(LEADER_LEASE_NAME).await? else {
            return Ok(StandbyOutcome::MissingLease);
        };
        let spec = lease.spec.as_ref();
        let holder = spec.and_then(|spec| spec.holder_identity.as_deref());
        if holder == Some(self.identity.as_str()) {
            // This replica's previous process (or a timed-out generation) still
            // owns the Lease. Refresh it with a CAS update before promoting so a
            // stale renewTime can never be adopted without a successful write.
            return match self.renew_once().await? {
                RenewOutcome::Renewed => {
                    self.promote();
                    Ok(StandbyOutcome::Promoted)
                }
                RenewOutcome::Lost(_) | RenewOutcome::Retry => Ok(StandbyOutcome::Standby),
            };
        }
        let now = Timestamp::now();
        let available =
            holder.is_none() || spec.is_none_or(|spec| lease_expired(spec, now, self.lease_ttl));
        if available {
            return match self.claim_lease(&lease).await? {
                ClaimOutcome::Claimed => {
                    self.promote();
                    Ok(StandbyOutcome::Promoted)
                }
                ClaimOutcome::Conflict => {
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

    async fn claim_lease(&self, current: &Lease) -> Result<ClaimOutcome, kube::Error> {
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
        match self
            .lease
            .replace(LEADER_LEASE_NAME, &PostParams::default(), &next)
            .await
        {
            Ok(_) => Ok(ClaimOutcome::Claimed),
            Err(error) if is_conflict(&error) => Ok(ClaimOutcome::Conflict),
            Err(error) => Err(error),
        }
    }

    async fn renew_once(&self) -> Result<RenewOutcome, kube::Error> {
        let Some(current) = self.lease.get_opt(LEADER_LEASE_NAME).await? else {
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
        match self
            .lease
            .replace(LEADER_LEASE_NAME, &PostParams::default(), &next)
            .await
        {
            Ok(_) => Ok(RenewOutcome::Renewed),
            Err(error) if is_conflict(&error) => match self.lease.get_opt(LEADER_LEASE_NAME).await?
            {
                Some(latest)
                    if latest
                        .spec
                        .as_ref()
                        .and_then(|spec| spec.holder_identity.as_deref())
                        == Some(self.identity.as_str()) =>
                {
                    Ok(RenewOutcome::Retry)
                }
                _ => Ok(RenewOutcome::Lost("the leader Lease was taken over")),
            },
            Err(error) => Err(error),
        }
    }

    /// Stops the election loop; used together with [`LeaderTasks::shutdown`].
    fn stop(&self) {
        self.shutdown.cancel();
        self.changed.notify_waiters();
    }

    /// Demotes and releases the Lease with an empty holder identity.
    pub(crate) async fn release_lease(&self) {
        if !self.enabled {
            return;
        }
        let generation = self.step_down().map(|(generation, token)| {
            self.finish_step_down(token);
            generation
        });
        let timeout = self.watchdog.max(Duration::from_secs(1));
        match tokio::time::timeout(timeout, self.release_lease_update()).await {
            Ok(Ok(true)) => tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.leader_released",
                generation = generation.unwrap_or(0),
                "Supervisor released the leader Lease"
            ),
            Ok(Ok(false)) => {}
            Ok(Err(error)) => tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.leader_release_failed",
                generation = generation.unwrap_or(0),
                error = %error,
                "the leader Lease could not be released; its TTL remains the fallback"
            ),
            Err(_) => tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.leader_release_timed_out",
                generation = generation.unwrap_or(0),
                "the leader Lease release timed out; its TTL remains the fallback"
            ),
        }
    }

    async fn release_lease_update(&self) -> Result<bool, kube::Error> {
        let Some(current) = self.lease.get_opt(LEADER_LEASE_NAME).await? else {
            return Ok(false);
        };
        if current
            .spec
            .as_ref()
            .and_then(|spec| spec.holder_identity.as_deref())
            != Some(self.identity.as_str())
        {
            return Ok(false);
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
        match self
            .lease
            .replace(LEADER_LEASE_NAME, &PostParams::default(), &next)
            .await
        {
            Ok(_) => Ok(true),
            Err(error) if is_conflict(&error) => Ok(false),
            Err(error) => Err(error),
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

    /// Stops election, releases a held Lease, and stops the leader work loop.
    pub async fn shutdown(self, leader: &LeaderRuntime) {
        leader.stop();
        let _ = self.election.await;
        leader.release_lease().await;
        self.coordinator.abort();
        let _ = self.coordinator.await;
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

fn is_conflict(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(response) if response.code == 409)
}

#[cfg(test)]
mod tests {
    use super::*;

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
