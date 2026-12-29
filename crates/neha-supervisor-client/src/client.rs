//! The Worker Supervisor's HTTP surface.
//!
//! The Supervisor wire protocol: request construction, the bounded retry
//! budget, and the classification of one answer. This is the only place that
//! knows the Supervisor's URLs, headers, and status codes. The reset tracking
//! types live in `reset.rs`; the runtime and its phases stay in `workers.rs`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use neha::cluster::{
    CAPACITY_EXHAUSTED_CODE, CAPACITY_PRESSURE_HEADER, CapacityPressure, CapacitySnapshot,
    CreateWorkerRequest, ResetAcceptedResponse, ResetState, ResetStatusResponse,
    StartWorkerRequest, StartWorkerResponse, StartWorkerStatus,
};
use neha::diagnostics::scrub_error;
use neha::id::Id;

use crate::config::{
    ConnectRetryPolicy, CreateOutcome, DEFAULT_IMAGE_PULL_RETRY, IMAGE_PULL_RETRY_MAX,
    RESET_POLL_BASE, RESET_POLL_MAX, RESET_TIMEOUT, SUPERVISOR_ATTEMPTS, SUPERVISOR_RETRY_BASE,
    SUPERVISOR_RETRY_MAX, StartError, StartOutcome, WorkerConfig,
};
use crate::reset::{
    ResetError, ResetPoll, ResetPostOutcome, ResetStatus, ResetStatusError, ResetTracking,
};
use crate::transfer::{
    ArchiveStatus, ArchiveStatusWire, ArchiveWireRequest, CancelArchiveOutcome, RestoreStart,
    RestoreStatus, RestoreStatusWire, RestoreWireRequest, TransferAcceptedWire,
    TransferPostOutcome, TransferStatusOutcome,
};

/// The shortest wait the client accepts before polling a queued Worker again.
pub(crate) const QUEUE_RETRY_MIN: Duration = Duration::from_millis(100);
/// The longest wait the client accepts before polling a queued Worker again.
///
/// A malformed Supervisor answer must not produce a wait that overflows a
/// caller's `Instant + Duration` deadline or parks a Worker indefinitely.
pub(crate) const QUEUE_RETRY_MAX: Duration = Duration::from_secs(30);

/// The small internal API the Supervisor exposes.
pub struct SupervisorClient {
    client: Arc<reqwest::Client>,
    base: String,
    token: String,
    space_id: Option<String>,
    public_host: Option<String>,
    image: Option<String>,
    reset_lost_window: Duration,
    reset_running_timeout: Duration,
    connect_retry: ConnectRetryPolicy,
}

/// Reads the bounded Retry-After wait from a Supervisor answer.
///
/// Production follows RFC 9110 integer delay-seconds; test builds also accept
/// fractional seconds so a fake Supervisor can exercise a sub-second retry window.
fn retry_after_duration(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let value = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    #[cfg(any(test, feature = "test-support"))]
    {
        let seconds = value.parse::<f64>().ok()?;
        Duration::try_from_secs_f64(seconds).ok()
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        value.parse::<u64>().ok().map(Duration::from_secs)
    }
}

/// Transport error produced before any HTTP status arrives from the Supervisor.
enum TransportError {
    /// The request builder could not be cloned for retries.
    NotCloneable,
    /// The HTTP client returned a transport error.
    Http(reqwest::Error),
}

/// One Supervisor answer, classified before the Space retries anything.
pub enum SupervisorReply {
    /// The ordinary answer; the caller reads its status and body.
    Response(reqwest::Response),
    /// The Worker image is still downloading. Retrying inside this request
    /// only repeats the wait, so the Space treats it as progress.
    ImagePulling {
        /// The `Retry-After` the Supervisor published, when it did.
        retry_after: Duration,
    },
    /// The Hosted Worker queue is full. Asking again inside this request only
    /// repeats the refusal, so the Space reports it without burning retries.
    CapacityExhausted {
        /// The readable detail the Supervisor published.
        detail: String,
    },
}

impl SupervisorReply {
    /// Returns the response, or the failure a non-create caller reports.
    ///
    /// Only a create can normally observe `image_pulling`; a start, stop,
    /// delete, or status read that sees it is a Supervisor failure like any
    /// other transient status.
    pub(crate) fn response(self, operation: &str) -> Result<reqwest::Response, String> {
        match self {
            Self::Response(response) => Ok(response),
            Self::ImagePulling { .. } => Err(format!(
                "the Supervisor {operation} request answered 503: the Worker image is being pulled"
            )),
            Self::CapacityExhausted { .. } => Err(format!(
                "the Supervisor {operation} request answered 503: the Hosted Worker queue is full"
            )),
        }
    }
}

impl SupervisorClient {
    #[cfg(test)]
    pub(crate) fn new(config: &WorkerConfig) -> Result<Self, String> {
        Self::with_http(config, Arc::new(build_http_client()?))
    }

    pub fn with_http(config: &WorkerConfig, client: Arc<reqwest::Client>) -> Result<Self, String> {
        config.validate_desktop_limits()?;
        Ok(Self {
            client,
            base: config.supervisor_url.clone(),
            token: config.supervisor_token.clone(),
            space_id: config.space_id.clone(),
            public_host: config.public_host.clone(),
            image: config.image.clone(),
            reset_lost_window: config.reset_lost_window,
            reset_running_timeout: config.reset_running_timeout,
            connect_retry: config.connect_retry,
        })
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn http_for_test(&self) -> &Arc<reqwest::Client> {
        &self.client
    }

    /// Returns the Supervisor base URL for tests that build a raw request.
    #[cfg(test)]
    pub(crate) fn base_for_test(&self) -> &str {
        &self.base
    }

    /// Swaps the pooled client so a test can script its transport.
    #[cfg(test)]
    pub(crate) fn set_http(&mut self, client: Arc<reqwest::Client>) {
        self.client = client;
    }

    pub async fn create(
        &self,
        computer: Id,
        workspace: &str,
        token: &str,
        epoch: u64,
    ) -> Result<CreateOutcome, String> {
        let body = CreateWorkerRequest {
            computer: computer.to_string(),
            workspace: workspace.to_owned(),
            space_id: self.space_id.clone(),
            public_host: self.public_host.clone(),
            token: token.to_owned(),
            image: self.image.clone(),
        };
        let request = self
            .client
            .post(format!("{}/v1/workers", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
            .json(&body);
        let response = self.send("create", request).await?;
        match response {
            SupervisorReply::ImagePulling { retry_after } => {
                Ok(CreateOutcome::ImagePulling { retry_after })
            }
            SupervisorReply::CapacityExhausted { .. } => Err(
                "the Supervisor create request answered 503: the Hosted Worker queue is full"
                    .to_owned(),
            ),
            SupervisorReply::Response(response) => {
                if response.status().is_success() {
                    Ok(CreateOutcome::Created)
                } else {
                    let status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    // A Local Supervisor turns its recorded pull failure into
                    // a coded 502; every other non-success create stays an
                    // ordinary error the manager only warns about.
                    if supervisor_body_code(&body).as_deref() == Some("image_pull_failed") {
                        let detail = supervisor_body_error(&body).unwrap_or_else(|| {
                            format!("the Supervisor create request answered {status}")
                        });
                        return Ok(CreateOutcome::PullFailed(scrub_error(&detail)));
                    }
                    Err(supervisor_status_failure("create", status, &body))
                }
            }
        }
    }

    /// Starts a Worker with the default interactive request.
    ///
    /// This convenience wrapper still sends a request body, so a Supervisor
    /// that knows queued starts answers with the real outcome.
    pub async fn start(&self, computer: Id, epoch: u64) -> Result<StartOutcome, StartError> {
        self.start_with(computer, epoch, &StartWorkerRequest::default())
            .await
    }

    /// Starts a Worker and reports whether it started or waits for a slot.
    pub async fn start_with(
        &self,
        computer: Id,
        epoch: u64,
        start: &StartWorkerRequest,
    ) -> Result<StartOutcome, StartError> {
        let mut request = self
            .client
            .post(format!("{}/v1/workers/{computer}/start", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
            .json(start);
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let reply = self
            .send("start", request)
            .await
            .map_err(StartError::Failed)?;
        let response = match reply {
            SupervisorReply::Response(response) => response,
            SupervisorReply::CapacityExhausted { detail } => {
                return Err(StartError::CapacityExhausted(scrub_error(&detail)));
            }
            SupervisorReply::ImagePulling { .. } => {
                return Err(StartError::Failed(
                    "the Supervisor start request answered 503: the Worker image is being pulled"
                        .to_owned(),
                ));
            }
        };
        let status = response.status();
        if status == reqwest::StatusCode::ACCEPTED {
            let body = response.text().await.unwrap_or_default();
            // The Supervisor protocol answers an object. Serde would also
            // accept a positional array for a derived struct; keep that
            // refusal so a malformed reply cannot look like a queued start.
            let value: serde_json::Value = serde_json::from_str(&body).map_err(|_| {
                StartError::Failed("the Supervisor start answer was not a queued answer".to_owned())
            })?;
            if !value.is_object() {
                return Err(StartError::Failed(
                    "the Supervisor start answer was not a queued answer object".to_owned(),
                ));
            }
            let queued: StartWorkerResponse = serde_json::from_value(value).map_err(|_| {
                StartError::Failed("the Supervisor start answer was not a queued answer".to_owned())
            })?;
            if queued.status != StartWorkerStatus::Queued {
                return Err(StartError::Failed(
                    "the Supervisor start answer named an unknown status".to_owned(),
                ));
            }
            let retry_after = Duration::from_millis(queued.retry_after_ms)
                .clamp(QUEUE_RETRY_MIN, QUEUE_RETRY_MAX);
            return Ok(StartOutcome::Queued {
                retry_after,
                pressure: queued.pressure,
                reason: queued.reason,
            });
        }
        if status.is_success() {
            let pressure = response
                .headers()
                .get(CAPACITY_PRESSURE_HEADER)
                .and_then(|value| value.to_str().ok())
                .and_then(CapacityPressure::parse);
            return Ok(StartOutcome::Started { pressure });
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(StartError::MissingContainer(
                supervisor_response_failure("start", response).await,
            ));
        }
        Err(StartError::Failed(
            supervisor_response_failure("start", response).await,
        ))
    }

    /// Reads the Supervisor's live Hosted Worker capacity.
    ///
    /// An older Supervisor without the route answers `404`, which this reports
    /// as `Ok(None)` so callers treat capacity pressure as unknown.
    pub async fn capacity(&self) -> Result<Option<CapacitySnapshot>, String> {
        let request = self
            .client
            .get(format!("{}/v1/capacity", self.base))
            .bearer_auth(&self.token);
        let response = self.send("capacity", request).await?;
        let response = match response {
            SupervisorReply::Response(response) => response,
            SupervisorReply::ImagePulling { .. } | SupervisorReply::CapacityExhausted { .. } => {
                return Err("the Supervisor capacity request answered 503".to_owned());
            }
        };
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(supervisor_response_failure("capacity", response).await);
        }
        let body = response.text().await.unwrap_or_default();
        let value: serde_json::Value = serde_json::from_str(&body)
            .map_err(|_| "the Supervisor capacity answer was invalid".to_owned())?;
        if !value.is_object() {
            return Err("the Supervisor capacity answer was not an object".to_owned());
        }
        serde_json::from_value::<CapacitySnapshot>(value)
            .map(Some)
            .map_err(|_| "the Supervisor capacity answer was invalid".to_owned())
    }

    pub async fn stop(&self, computer: Id, epoch: u64) -> Result<(), String> {
        self.post(computer, "stop", epoch).await
    }

    pub async fn delete(&self, computer: Id, epoch: u64) -> Result<(), String> {
        self.delete_worker(computer, epoch, false).await
    }

    /// Removes one Worker for a cleanup path where 404 and 422 both mean there
    /// is no volume left to clear.
    pub async fn delete_treating_gone(&self, computer: Id, epoch: u64) -> Result<(), String> {
        self.delete_worker(computer, epoch, true).await
    }

    async fn delete_worker(&self, computer: Id, epoch: u64, gone_422: bool) -> Result<(), String> {
        let mut request = self
            .client
            .delete(format!("{}/v1/workers/{computer}", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string());
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let response = self.send("delete", request).await?.response("delete")?;
        let status = response.status();
        // The Supervisor answers 404 when the worker is already gone, which is
        // the state the caller asked for. Cleanup paths treat 422 the same way.
        if status == reqwest::StatusCode::NOT_FOUND
            || (gone_422 && status == reqwest::StatusCode::UNPROCESSABLE_ENTITY)
        {
            return Ok(());
        }
        if status.is_success() {
            Ok(())
        } else {
            Err(supervisor_response_failure("delete", response).await)
        }
    }

    /// Stops and removes every worker that belongs to one Space.
    pub async fn delete_space_workers(
        &self,
        space_id: Id,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), String> {
        let request = self
            .client
            .delete(format!("{}/v1/spaces/{space_id}/workers", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
            .query(&[("keep_data", if keep_data { "true" } else { "false" })]);
        let response = self
            .send("delete Space workers", request)
            .await?
            .response("delete Space workers")?;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            Ok(())
        } else {
            Err(supervisor_response_failure("delete Space workers", response).await)
        }
    }

    pub async fn reset_status(&self, computer: Id) -> Result<ResetStatus, ResetStatusError> {
        let mut request = self
            .client
            .get(format!("{}/v1/workers/{computer}/reset", self.base))
            .bearer_auth(&self.token);
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let response = match self.send("read reset", request).await {
            Ok(SupervisorReply::Response(response)) => response,
            Ok(SupervisorReply::ImagePulling { .. })
            | Ok(SupervisorReply::CapacityExhausted { .. })
            | Err(_) => {
                return Err(ResetStatusError::Unavailable);
            }
        };
        if !response.status().is_success() {
            // The Supervisor answers 404 when it holds no Worker for this
            // Computer. An empty machine is a different answer from an
            // unreadable one: a reset may complete without polling a Job.
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                return Err(ResetStatusError::NotFound);
            }
            return Err(ResetStatusError::Unavailable);
        }
        // The Supervisor protocol answers an object. Serde would also accept a
        // positional array for a derived struct, which the previous explicit
        // field reads refused; keep that refusal so a malformed reply cannot
        // settle a reset.
        let value: serde_json::Value = response
            .json()
            .await
            .map_err(|_| ResetStatusError::Invalid)?;
        if !value.is_object() || !value.get("state").is_some_and(serde_json::Value::is_string) {
            return Err(ResetStatusError::Invalid);
        }
        let status: ResetStatusResponse =
            serde_json::from_value(value).map_err(|_| ResetStatusError::Invalid)?;
        Ok(ResetStatus {
            state: status.state,
            generation: status.generation,
        })
    }

    pub async fn poll_reset(&self, computer: Id, tracking: &mut ResetTracking) -> ResetPoll {
        let now = tokio::time::Instant::now();
        let status = match self.reset_status(computer).await {
            Ok(status) => status,
            // A tracked reset whose Worker disappeared cannot be confirmed by
            // polling: wait out the lost window exactly like an unreadable
            // status instead of reporting a completion it never saw. Once the
            // Supervisor reported the reset running, a consecutive not-found
            // is bounded by that same short window instead of the whole
            // running limit, because a Supervisor that forgot the Worker will
            // not report it again.
            Err(ResetStatusError::NotFound) => {
                tracking.none_since = None;
                if tracking.saw_running {
                    tracking.unreadable_since = None;
                    let since = *tracking.not_found_since.get_or_insert(now);
                    return if now.duration_since(since) >= self.reset_lost_window {
                        ResetPoll::Failed(ResetError::Definitive(
                            "the Supervisor lost the reset; reset again".to_owned(),
                        ))
                    } else if self.running_reset_expired(tracking, now) {
                        ResetPoll::Failed(ResetError::Definitive(
                            "the Supervisor reset did not finish; reset again".to_owned(),
                        ))
                    } else {
                        ResetPoll::Unavailable
                    };
                }
                let since = *tracking.unreadable_since.get_or_insert(now);
                return if now.duration_since(since) >= self.reset_lost_window {
                    ResetPoll::Failed(ResetError::Definitive(
                        "the Supervisor lost the reset; reset again".to_owned(),
                    ))
                } else {
                    ResetPoll::Unavailable
                };
            }
            Err(ResetStatusError::Unavailable) => {
                tracking.none_since = None;
                tracking.not_found_since = None;
                let since = *tracking.unreadable_since.get_or_insert(now);
                return if !tracking.saw_running
                    && now.duration_since(since) >= self.reset_lost_window
                {
                    ResetPoll::Failed(ResetError::Definitive(
                        "the Supervisor lost the reset; reset again".to_owned(),
                    ))
                } else if self.running_reset_expired(tracking, now) {
                    ResetPoll::Failed(ResetError::Definitive(
                        "the Supervisor reset did not finish; reset again".to_owned(),
                    ))
                } else {
                    ResetPoll::Unavailable
                };
            }
            Err(ResetStatusError::Invalid) => {
                tracking.none_since = None;
                tracking.not_found_since = None;
                let error = ResetError::Unknown("the Supervisor reset state is invalid".to_owned());
                let since = *tracking.unreadable_since.get_or_insert(now);
                return if !tracking.saw_running
                    && now.duration_since(since) >= self.reset_lost_window
                {
                    ResetPoll::Failed(ResetError::Definitive(
                        "the Supervisor lost the reset; reset again".to_owned(),
                    ))
                } else if self.running_reset_expired(tracking, now) {
                    ResetPoll::Failed(ResetError::Definitive(
                        "the Supervisor reset did not finish; reset again".to_owned(),
                    ))
                } else {
                    ResetPoll::Invalid(error)
                };
            }
        };
        tracking.unreadable_since = None;
        tracking.not_found_since = None;
        if status.state == ResetState::None {
            tracking.none_since.get_or_insert(now);
        } else {
            tracking.none_since = None;
        }
        if status.generation < tracking.before {
            return ResetPoll::Failed(ResetError::Definitive(
                "the Supervisor lost the reset; reset again".to_owned(),
            ));
        }
        if status.state == ResetState::None
            && tracking
                .none_since
                .is_some_and(|since| now.duration_since(since) >= self.reset_lost_window)
        {
            return ResetPoll::Failed(ResetError::Definitive(
                "the Supervisor lost the reset; reset again".to_owned(),
            ));
        }
        let matches_target = match tracking.target {
            Some(target) => status.generation == target,
            None => status.generation > tracking.before,
        };
        if matches_target {
            return match status.state {
                ResetState::Complete => ResetPoll::Complete,
                ResetState::Failed => ResetPoll::Failed(ResetError::Definitive(
                    "the reset failed; reset again".to_owned(),
                )),
                ResetState::None => self.pending_reset_poll(tracking, now),
                ResetState::Running => {
                    tracking.saw_running = true;
                    self.pending_reset_poll(tracking, now)
                }
            };
        }
        let acceptable_newer = match tracking.target {
            Some(target) => status.generation > target,
            None => status.generation > tracking.before,
        };
        if acceptable_newer {
            return match status.state {
                ResetState::Complete | ResetState::Failed if tracking.target.is_some() => {
                    ResetPoll::Released
                }
                ResetState::Complete => ResetPoll::Complete,
                ResetState::Failed => ResetPoll::Failed(ResetError::Definitive(
                    "the reset failed; reset again".to_owned(),
                )),
                ResetState::None => self.pending_reset_poll(tracking, now),
                ResetState::Running => {
                    tracking.saw_running = true;
                    self.pending_reset_poll(tracking, now)
                }
            };
        }
        if !tracking.saw_running && now.duration_since(tracking.started) >= self.reset_lost_window {
            return ResetPoll::Failed(ResetError::Definitive(
                "the Supervisor lost the reset; reset again".to_owned(),
            ));
        }
        self.pending_reset_poll(tracking, now)
    }

    /// Whether a reset that already reported `running` has outlived its total
    /// limit.
    fn running_reset_expired(&self, tracking: &ResetTracking, now: tokio::time::Instant) -> bool {
        tracking.saw_running && now.duration_since(tracking.started) >= self.reset_running_timeout
    }

    /// Keeps polling a reset unless its running limit has elapsed.
    fn pending_reset_poll(&self, tracking: &ResetTracking, now: tokio::time::Instant) -> ResetPoll {
        if self.running_reset_expired(tracking, now) {
            ResetPoll::Failed(ResetError::Definitive(
                "the Supervisor reset did not finish; reset again".to_owned(),
            ))
        } else {
            ResetPoll::Pending
        }
    }

    pub async fn post_reset(&self, computer: Id, epoch: u64) -> ResetPostOutcome {
        let mut request = self
            .client
            .post(format!("{}/v1/workers/{computer}/reset", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string());
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let connect_deadline = tokio::time::Instant::now() + self.connect_retry.budget;
        let mut maybe_accepted = false;
        let mut delay = SUPERVISOR_RETRY_BASE;
        for attempt in 1..=SUPERVISOR_ATTEMPTS {
            let response = match self
                .send_retrying_connect("reset", &request, connect_deadline)
                .await
            {
                Ok(response) => response,
                Err(_) => return ResetPostOutcome::Unknown,
            };
            let status = response.status();
            if matches!(
                status,
                reqwest::StatusCode::SERVICE_UNAVAILABLE | reqwest::StatusCode::TOO_MANY_REQUESTS
            ) {
                maybe_accepted = true;
                if attempt == SUPERVISOR_ATTEMPTS {
                    return ResetPostOutcome::Unknown;
                }
                let mut wait = delay;
                if let Some(retry_after) = retry_after_duration(response.headers()) {
                    wait = wait.max(retry_after.min(Duration::from_secs(5)));
                }
                tokio::time::sleep(wait).await;
                delay = (delay * 2).min(SUPERVISOR_RETRY_MAX);
                continue;
            }
            if maybe_accepted
                && matches!(
                    status,
                    reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::CONFLICT
                )
            {
                return ResetPostOutcome::Unknown;
            }
            if status == reqwest::StatusCode::NOT_FOUND {
                return ResetPostOutcome::NotFound;
            }
            if status.is_server_error() {
                return ResetPostOutcome::Unknown;
            }
            if !status.is_success() {
                return ResetPostOutcome::Rejected(ResetError::Definitive(
                    supervisor_response_failure("reset", response).await,
                ));
            }
            // An accepted reset is an object; a positional array is malformed,
            // and the outcome must stay unknown exactly as before.
            let value: serde_json::Value = match response.json().await {
                Ok(value) => value,
                Err(_) => return ResetPostOutcome::Unknown,
            };
            if !value.is_object() {
                return ResetPostOutcome::Unknown;
            }
            let accepted: ResetAcceptedResponse = match serde_json::from_value(value) {
                Ok(accepted) => accepted,
                Err(_) => return ResetPostOutcome::Unknown,
            };
            return ResetPostOutcome::Accepted(accepted.generation);
        }
        ResetPostOutcome::Unknown
    }

    /// Sends one `POST /v1/workers/{computer}/archive`.
    pub async fn archive_start(
        &self,
        computer: Id,
        epoch: u64,
        generation: i64,
        workspace: &str,
        url: &str,
        headers: &BTreeMap<String, String>,
    ) -> TransferPostOutcome {
        let Ok(generation) = u64::try_from(generation) else {
            return TransferPostOutcome::Rejected("the archive generation is invalid".to_owned());
        };
        let body = ArchiveWireRequest {
            space_id: self.space_id.clone(),
            workspace: workspace.to_owned(),
            public_host: self.public_host.clone(),
            generation,
            url: url.to_owned(),
            headers: headers.clone(),
        };
        let request = self
            .client
            .post(format!("{}/v1/workers/{computer}/archive", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
            .json(&body);
        self.post_transfer("archive", request).await
    }

    /// Sends one `DELETE /v1/workers/{computer}/archive`.
    ///
    /// The query carries the archive generation and, when the Space has one,
    /// the same `space_id` that every other mutating worker route sends.
    /// Only a `204` confirms the cancellation: a `409` means the Supervisor
    /// cannot safely cancel this generation (it may already have completed),
    /// and an older Supervisor answers `404` or `405` for the missing route.
    /// Every other answer leaves the caller on its original polling path.
    pub async fn cancel_archive(
        &self,
        computer: Id,
        epoch: u64,
        generation: i64,
    ) -> CancelArchiveOutcome {
        let Ok(generation) = u64::try_from(generation) else {
            return CancelArchiveOutcome::Failed("the archive generation is invalid".to_owned());
        };
        let mut query = vec![("generation", generation.to_string())];
        if let Some(space_id) = &self.space_id {
            query.push(("space_id", space_id.clone()));
        }
        let request = self
            .client
            .delete(format!("{}/v1/workers/{computer}/archive", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
            .query(&query);
        let response = match self.send("cancel archive", request).await {
            Ok(SupervisorReply::Response(response)) => response,
            Ok(SupervisorReply::ImagePulling { .. })
            | Ok(SupervisorReply::CapacityExhausted { .. }) => {
                return CancelArchiveOutcome::Failed(
                    "the Supervisor cancel archive request answered 503".to_owned(),
                );
            }
            Err(error) => return CancelArchiveOutcome::Failed(error),
        };
        let status = response.status();
        if status == reqwest::StatusCode::NO_CONTENT {
            CancelArchiveOutcome::Cancelled
        } else if status == reqwest::StatusCode::CONFLICT {
            CancelArchiveOutcome::Refused(
                supervisor_response_failure("cancel archive", response).await,
            )
        } else if matches!(
            status,
            reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::METHOD_NOT_ALLOWED
        ) {
            CancelArchiveOutcome::Unsupported
        } else {
            CancelArchiveOutcome::Failed(
                supervisor_response_failure("cancel archive", response).await,
            )
        }
    }

    /// Reads one `GET /v1/workers/{computer}/archive`.
    pub async fn archive_status(&self, computer: Id) -> TransferStatusOutcome<ArchiveStatus> {
        let mut request = self
            .client
            .get(format!("{}/v1/workers/{computer}/archive", self.base))
            .bearer_auth(&self.token);
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        match self
            .get_transfer::<ArchiveStatusWire>("read archive", request)
            .await
        {
            TransferStatusOutcome::Status(wire) => TransferStatusOutcome::Status(ArchiveStatus {
                state: wire.state,
                generation: wire.generation,
                sha256: wire.sha256,
                bytes: wire.bytes,
            }),
            TransferStatusOutcome::Missing => TransferStatusOutcome::Missing,
            TransferStatusOutcome::Invalid(error) => TransferStatusOutcome::Invalid(error),
            TransferStatusOutcome::Unavailable(error) => TransferStatusOutcome::Unavailable(error),
        }
    }

    /// Sends one `POST /v1/workers/{computer}/restore`.
    pub async fn restore_start(
        &self,
        computer: Id,
        epoch: u64,
        start: RestoreStart<'_>,
    ) -> TransferPostOutcome {
        let Ok(generation) = u64::try_from(start.generation) else {
            return TransferPostOutcome::Rejected("the restore generation is invalid".to_owned());
        };
        let body = RestoreWireRequest {
            space_id: self.space_id.clone(),
            workspace: start.workspace.to_owned(),
            public_host: self.public_host.clone(),
            token: start.token.to_owned(),
            image: self.image.clone(),
            generation,
            download_url: start.download_url.to_owned(),
            download_headers: start.download_headers.clone(),
            sha256: start.sha256.to_owned(),
        };
        let request = self
            .client
            .post(format!("{}/v1/workers/{computer}/restore", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
            .json(&body);
        self.post_transfer("restore", request).await
    }

    /// Reads one `GET /v1/workers/{computer}/restore`.
    pub async fn restore_status(&self, computer: Id) -> TransferStatusOutcome<RestoreStatus> {
        let mut request = self
            .client
            .get(format!("{}/v1/workers/{computer}/restore", self.base))
            .bearer_auth(&self.token);
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        match self
            .get_transfer::<RestoreStatusWire>("read restore", request)
            .await
        {
            TransferStatusOutcome::Status(wire) => TransferStatusOutcome::Status(RestoreStatus {
                state: wire.state,
                generation: wire.generation,
            }),
            TransferStatusOutcome::Missing => TransferStatusOutcome::Missing,
            TransferStatusOutcome::Invalid(error) => TransferStatusOutcome::Invalid(error),
            TransferStatusOutcome::Unavailable(error) => TransferStatusOutcome::Unavailable(error),
        }
    }

    /// Classifies one transfer POST answer.
    async fn post_transfer(
        &self,
        operation: &str,
        request: reqwest::RequestBuilder,
    ) -> TransferPostOutcome {
        let response = match self.send(operation, request).await {
            Ok(SupervisorReply::Response(response)) => response,
            Ok(SupervisorReply::ImagePulling { .. }) => {
                return TransferPostOutcome::Unavailable(format!(
                    "the Supervisor {operation} request answered 503: the Worker image is being pulled"
                ));
            }
            Ok(SupervisorReply::CapacityExhausted { .. }) => {
                return TransferPostOutcome::Unavailable(format!(
                    "the Supervisor {operation} request answered 503: the Hosted Worker queue is full"
                ));
            }
            Err(error) => return TransferPostOutcome::Unavailable(error),
        };
        let status = response.status();
        if status.is_success() {
            match response.json::<TransferAcceptedWire>().await {
                Ok(_) => TransferPostOutcome::Accepted,
                Err(_) => TransferPostOutcome::Unavailable(format!(
                    "the Supervisor {operation} request answered an unreadable body"
                )),
            }
        } else if status == reqwest::StatusCode::NOT_FOUND {
            TransferPostOutcome::Missing
        } else if status == reqwest::StatusCode::CONFLICT {
            TransferPostOutcome::Conflict(supervisor_response_failure(operation, response).await)
        } else if status.is_server_error() {
            TransferPostOutcome::Unavailable(supervisor_response_failure(operation, response).await)
        } else {
            TransferPostOutcome::Rejected(supervisor_response_failure(operation, response).await)
        }
    }

    /// Reads and validates one transfer status answer.
    async fn get_transfer<T: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        request: reqwest::RequestBuilder,
    ) -> TransferStatusOutcome<T> {
        let response = match self.send(operation, request).await {
            Ok(SupervisorReply::Response(response)) => response,
            Ok(SupervisorReply::ImagePulling { .. }) => {
                return TransferStatusOutcome::Unavailable(format!(
                    "the Supervisor {operation} request answered 503: the Worker image is being pulled"
                ));
            }
            Ok(SupervisorReply::CapacityExhausted { .. }) => {
                return TransferStatusOutcome::Unavailable(format!(
                    "the Supervisor {operation} request answered 503: the Hosted Worker queue is full"
                ));
            }
            Err(error) => return TransferStatusOutcome::Unavailable(error),
        };
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return TransferStatusOutcome::Missing;
        }
        if !status.is_success() {
            return TransferStatusOutcome::Unavailable(
                supervisor_response_failure(operation, response).await,
            );
        }
        let value: serde_json::Value = match response.json().await {
            Ok(value) => value,
            Err(_) => {
                return TransferStatusOutcome::Invalid(format!(
                    "the Supervisor {operation} answer is not JSON"
                ));
            }
        };
        if !value.is_object() || !value.get("state").is_some_and(serde_json::Value::is_string) {
            return TransferStatusOutcome::Invalid(format!(
                "the Supervisor {operation} answer is not a status object"
            ));
        }
        match serde_json::from_value::<T>(value) {
            Ok(status) => TransferStatusOutcome::Status(status),
            Err(_) => TransferStatusOutcome::Invalid(format!(
                "the Supervisor {operation} answer is malformed"
            )),
        }
    }

    pub async fn wait_for_reset(
        &self,
        computer: Id,
        tracking: &mut ResetTracking,
    ) -> Result<(), ResetError> {
        let mut delay = RESET_POLL_BASE;
        loop {
            match self.poll_reset(computer, tracking).await {
                ResetPoll::Complete => return Ok(()),
                ResetPoll::Failed(error) => return Err(error),
                ResetPoll::Released => {
                    return Err(ResetError::Unknown(
                        "a newer reset generation replaced this operation".to_owned(),
                    ));
                }
                ResetPoll::Invalid(error) => return Err(error),
                ResetPoll::Pending | ResetPoll::Unavailable => {}
            }
            let remaining = RESET_TIMEOUT.saturating_sub(tracking.started.elapsed());
            if remaining.is_zero() {
                return Err(ResetError::Unknown(
                    "the Supervisor reset did not finish; retry the reset".to_owned(),
                ));
            }
            tokio::time::sleep(delay.min(remaining)).await;
            delay = (delay * 2).min(RESET_POLL_MAX);
        }
    }

    #[cfg(test)]
    pub(crate) async fn reset(&self, computer: Id, epoch: u64) -> Result<(), ResetError> {
        let before = match self.reset_status(computer).await {
            Ok(status) => status.generation,
            Err(_) => {
                return Err(ResetError::Definitive(
                    "cannot read the Supervisor reset generation; reset again".to_owned(),
                ));
            }
        };
        let mut tracking = ResetTracking::new(before);
        match self.post_reset(computer, epoch).await {
            ResetPostOutcome::Accepted(target) => tracking.target = Some(target),
            ResetPostOutcome::Rejected(error) => return Err(error),
            ResetPostOutcome::NotFound => {
                return Err(ResetError::Definitive(
                    "the Supervisor has no Worker for this Computer".to_owned(),
                ));
            }
            ResetPostOutcome::Unknown => {
                return Err(ResetError::Unknown(
                    "the Supervisor reset request was not confirmed".to_owned(),
                ));
            }
        }
        self.wait_for_reset(computer, &mut tracking).await
    }

    async fn post(&self, computer: Id, action: &str, epoch: u64) -> Result<(), String> {
        let mut request = self
            .client
            .post(format!("{}/v1/workers/{computer}/{action}", self.base))
            .bearer_auth(&self.token)
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string());
        if let Some(space_id) = &self.space_id {
            request = request.query(&[("space_id", space_id)]);
        }
        let response = self.send(action, request).await?.response(action)?;
        // The Supervisor answers 404 when the Worker was never provisioned or
        // is already gone, which is the state the caller asked for.
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        if response.status().is_success() {
            Ok(())
        } else {
            Err(supervisor_response_failure(action, response).await)
        }
    }

    /// Sends one request, retrying TCP connect refusals up to
    /// `connect_deadline`.
    ///
    /// A connect refusal guarantees no bytes reached the Supervisor, so
    /// retrying survives a Supervisor `Recreate` restart window cleanly and is
    /// safe even for non-idempotent POSTs such as `/reset`.
    async fn send_retrying_connect(
        &self,
        operation: &str,
        request: &reqwest::RequestBuilder,
        connect_deadline: tokio::time::Instant,
    ) -> Result<reqwest::Response, TransportError> {
        let mut delay = self.connect_retry.base;
        let mut attempt: usize = 0;
        loop {
            attempt += 1;
            let Some(cloned) = request.try_clone() else {
                return Err(TransportError::NotCloneable);
            };
            match cloned.send().await {
                Ok(response) => return Ok(response),
                Err(error) if error.is_connect() => {
                    let remaining =
                        connect_deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(TransportError::Http(error));
                    }
                    tracing::debug!(
                        operation,
                        attempt,
                        "the Supervisor connection was refused; retrying"
                    );
                    tokio::time::sleep(delay.min(remaining)).await;
                    delay = delay.saturating_mul(2).min(self.connect_retry.max_delay);
                }
                Err(error) => return Err(TransportError::Http(error)),
            }
        }
    }

    /// Sends one request, retrying only the Supervisor's bounded transient
    /// failures. A 409 or 400 is final; the caller needs its status and body
    /// to act on it.
    ///
    /// A `503` whose body names `image_pulling` is a wait, not a failure: the
    /// pull of the 1.83 GB Worker image takes minutes, so retrying four times
    /// inside one request only burns the caller's pass. It returns after the
    /// first attempt and the manager asks again on its next interval.
    ///
    /// A refused connection is a transient failure too: recreating the
    /// Supervisor process leaves a multi-second window with no endpoint, so
    /// connect refusals use their own capped exponential backoff budget
    /// separate from the short HTTP `503`/`429` retry loop.
    pub(crate) async fn send(
        &self,
        operation: &str,
        request: reqwest::RequestBuilder,
    ) -> Result<SupervisorReply, String> {
        let connect_deadline = tokio::time::Instant::now() + self.connect_retry.budget;
        let mut delay = SUPERVISOR_RETRY_BASE;
        for attempt in 1..=SUPERVISOR_ATTEMPTS {
            let response = match self
                .send_retrying_connect(operation, &request, connect_deadline)
                .await
            {
                Ok(response) => response,
                Err(TransportError::NotCloneable) => {
                    return Err("the Supervisor request cannot be retried".to_owned());
                }
                Err(TransportError::Http(error)) => {
                    return Err(supervisor_failure(operation, &error));
                }
            };
            let status = response.status();
            if !matches!(
                status,
                reqwest::StatusCode::SERVICE_UNAVAILABLE | reqwest::StatusCode::TOO_MANY_REQUESTS
            ) {
                return Ok(SupervisorReply::Response(response));
            }
            // Both transient statuses carry a bounded, small body. Reading it
            // is what lets a 503 tell the image pull apart from a request
            // budget timeout, and the final attempt already needs the text for
            // its error.
            let retry_after = retry_after_duration(response.headers());
            let body = response.text().await.unwrap_or_default();
            if status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                && supervisor_body_code(&body).as_deref() == Some("image_pulling")
            {
                return Ok(SupervisorReply::ImagePulling {
                    retry_after: retry_after
                        .unwrap_or(DEFAULT_IMAGE_PULL_RETRY)
                        .min(IMAGE_PULL_RETRY_MAX),
                });
            }
            // A full Hosted Worker queue is a settled refusal: the Space
            // reports it as its own outcome instead of retrying inside the
            // request. Reading the body first is what distinguishes it from the
            // image wait above.
            if status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                && supervisor_body_code(&body).as_deref() == Some(CAPACITY_EXHAUSTED_CODE)
            {
                let detail = supervisor_body_error(&body)
                    .unwrap_or_else(|| "the Hosted Compute queue is full".to_owned());
                return Ok(SupervisorReply::CapacityExhausted {
                    detail: scrub_error(&detail),
                });
            }
            if attempt == SUPERVISOR_ATTEMPTS {
                return Err(supervisor_status_failure(operation, status, &body));
            }
            let mut wait = delay;
            if let Some(retry_after) = retry_after {
                wait = wait.max(retry_after.min(Duration::from_secs(5)));
            }
            tokio::time::sleep(wait).await;
            delay = (delay * 2).min(SUPERVISOR_RETRY_MAX);
        }
        unreachable!("the retry loop returns on its final attempt")
    }
}

/// Builds the Worker Supervisor pool with its standalone timeout policy.
///
/// Proxies are disabled because the Supervisor is always local or cluster-internal
/// infrastructure and must never be routed through an ambient `HTTP_PROXY`.
pub fn build_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "the worker Supervisor client cannot be built".to_owned())
}

/// A Supervisor failure without its display text.
///
/// Reqwest formats a custom HTTP reason phrase into its error, and a proxy or
/// Supervisor controls that phrase. Only the fixed operation and a status
/// code or transport class leave the Space.
fn supervisor_failure(operation: &str, error: &reqwest::Error) -> String {
    if let Some(status) = error.status() {
        return format!("the Supervisor {operation} request answered {status}");
    }
    if error.is_timeout() {
        return format!("the Supervisor {operation} request timed out");
    }
    if error.is_connect() {
        return format!("the Supervisor {operation} request could not connect");
    }
    format!("the Supervisor {operation} request failed")
}

/// Formats a non-success answer without trusting an arbitrary reason phrase.
async fn supervisor_response_failure(operation: &str, response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    supervisor_status_failure(operation, status, &body)
}

/// Formats a non-success status and its already-read body.
fn supervisor_status_failure(operation: &str, status: reqwest::StatusCode, body: &str) -> String {
    let detail = supervisor_body_error(body).unwrap_or_else(|| body.to_owned());
    let summary = scrub_error(&detail);
    if summary.trim().is_empty() {
        format!("the Supervisor {operation} request answered {status}")
    } else {
        format!(
            "the Supervisor {operation} request answered {status}: {}",
            summary.trim()
        )
    }
}

/// The readable `error` a Supervisor body carries, when it carries one.
fn supervisor_body_error(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.as_str())
                .map(str::to_owned)
        })
}

/// The stable `code` a Supervisor body carries, when it carries one.
///
/// The code is the only part of a `503` that tells the Local image wait apart
/// from a request-budget timeout, and it is what distinguishes a recorded pull
/// failure from every other `502`.
fn supervisor_body_code(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("code")
                .and_then(|code| code.as_str())
                .map(str::to_owned)
        })
}

/// Stops and removes every worker that belongs to one Space.
#[doc(hidden)]
pub async fn stop_space_workers(
    config: &WorkerConfig,
    http: Arc<reqwest::Client>,
    space_id: &str,
    keep_data: bool,
    epoch: u64,
) -> Result<(), String> {
    let space_id = space_id
        .parse::<Id>()
        .map_err(|_| "the Space is not an identifier".to_owned())?;
    let client = SupervisorClient::with_http(config, http)?;
    client
        .delete_space_workers(space_id, keep_data, epoch)
        .await
}
