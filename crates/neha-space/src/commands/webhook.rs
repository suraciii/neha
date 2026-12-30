//! Shared Webhook delivery admission: credential checks, 24-hour
//! deduplication, bounded queueing, rate limits, and queue draining.
//!
//! Every decision runs under the one `AutomationControl` lock, so an inbound
//! HTTP request, a local command, and the Automation loop never race over the
//! sealed per-Automation state or the selected occurrence.

use std::sync::Arc;

use axum::http::HeaderMap;
use neha::deployment::DeploymentMode;
use neha::flags::{FeatureFlag, FlagRuleSet, LabsOverride};
use neha::id::Id;
use neha::record::{AutomationOutcome, AutomationSkipReason, AutomationTrigger, WebhookAuthMode};
use neha::time::Timestamp;
use neha_bot::automation::{
    Admission, AutomationControl, AutomationOps, FireResult, WebhookInput, webhook_run_id,
};
use neha_bot::expiry::Expiry;
use neha_record::state::{AutomationView, StateRef};
use neha_record_sql::store::ProjectedStore;
use serde_json::{Value, json};

use crate::commands::AutomationEnv;
use crate::commands::plane::CommandPlane;
use crate::error::ApiError;
use crate::webhook::{
    self, DedupEntry, QueuedDelivery, WEBHOOK_BODY_LIMIT, WEBHOOK_MAX_IDEMPOTENCY_KEY_LEN,
    WEBHOOK_QUEUE_CAPACITY,
};

/// The narrow services Webhook admission needs from its caller.
///
/// A command handler builds this from its [`AutomationEnv`]; the server and
/// the Automation loop build it from their command plane. Keeping the services
/// explicit lets both the HTTP ingress and local commands share one admission
/// path without reaching through the whole command context.
pub(crate) struct WebhookEnv<'a> {
    pub(crate) state: StateRef<'a>,
    pub(crate) store: &'a ProjectedStore,
    pub(crate) secrets: &'a crate::secrets::Secrets,
    pub(crate) automation: &'a AutomationControl,
    pub(crate) expiry: &'a Expiry,
    pub(crate) flags: Arc<FlagRuleSet>,
}

impl<'a> WebhookEnv<'a> {
    /// Borrows the Webhook services from the command plane.
    pub(crate) fn from_plane(plane: &'a CommandPlane) -> Self {
        Self {
            state: &plane.state,
            store: &plane.store,
            secrets: &plane.secrets,
            automation: &plane.automation,
            expiry: &plane.expiry,
            flags: plane.effective_flags(),
        }
    }

    /// Borrows the Webhook services from an Automation command's capability
    /// environment.
    pub(crate) fn from_automation(context: &AutomationEnv<'a>) -> Self {
        Self {
            state: context.core.state,
            store: context.core.store,
            secrets: context.secrets.provider_keys,
            automation: context.core.automation,
            expiry: &context.core.expiry,
            flags: context.plugins.ruleset(context.core.config),
        }
    }
}

/// One refusal of a Webhook delivery or local trigger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The flag is off, or no Webhook Automation has this identifier.
    NotFound,
    /// Credential, signature, or configured secret is missing or wrong.
    Unauthorized,
    /// The Automation or every Automation in the Space is paused.
    Paused(String),
    /// The request body, content type, or idempotency key is wrong.
    InvalidPayload(String),
    /// A nonempty body declared a content type other than JSON or text.
    UnsupportedMediaType,
    /// The body exceeds the 64 KiB Webhook limit.
    PayloadTooLarge,
    /// A per-Automation, Space, or queue limit refused this delivery.
    RateLimited { retry_after_seconds: u64 },
    /// The Space could not read or save its sealed Webhook state.
    Internal,
}

impl Refusal {
    /// Maps a refusal to the command surface's error shape.
    pub(crate) fn into_api_error(self) -> ApiError {
        use axum::http::StatusCode;
        use neha::error::ErrorCode;
        match self {
            Self::NotFound => ApiError::not_found("no such Automation"),
            Self::Unauthorized => ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "unauthorized",
            ),
            Self::Paused(message) => ApiError::conflict(message),
            Self::InvalidPayload(message) => ApiError::invalid_argument(message),
            Self::UnsupportedMediaType => ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                ErrorCode::InvalidArgument,
                "the Webhook accepts application/json or text/plain",
            ),
            Self::PayloadTooLarge => ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "the Webhook payload exceeds 64 KiB",
            ),
            Self::RateLimited {
                retry_after_seconds,
            } => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::RateLimited,
                format!(
                    "the Webhook rate or queue limit is reached; retry after {retry_after_seconds} seconds"
                ),
            ),
            Self::Internal => ApiError::internal("the Webhook state is unavailable"),
        }
    }
}

/// What a delivery did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryStatus {
    /// The Run was queued immediately.
    Accepted,
    /// The payload waits in the Automation's bounded queue.
    Queued,
    /// The same idempotency key named an earlier delivery within 24 hours.
    Deduplicated,
}

/// The answer of one admitted delivery.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WebhookAdmission {
    pub status: DeliveryStatus,
    pub firing_id: Id,
    pub outcome: Option<AutomationOutcome>,
    pub run: Option<Id>,
    pub wake_bot: bool,
}

/// Who owns the firing command for one delivery.
pub(crate) enum Owner<'a> {
    /// An external HTTP request: the firing command is derived from the
    /// occurrence and writes no command result for a User.
    External,
    /// An authenticated local command: the surface command owns idempotent
    /// retries, and an immediate firing records its result under that command.
    Local {
        command: Id,
        fingerprint: &'a str,
        user: Id,
    },
}

/// What the HTTP handler learned while authenticating one request.
pub(crate) struct AuthenticatedWebhook {
    pub work: AutomationView,
    pub idempotency_key: Option<String>,
}

/// Whether the Webhook feature is enabled for this Space.
pub(crate) fn webhook_enabled(env: &WebhookEnv<'_>) -> bool {
    let space_enabled = env
        .state
        .read()
        .ok()
        .and_then(|state| state.space_lab_override(FeatureFlag::WebhookTriggers.meta().key));
    env.flags.is_enabled(
        FeatureFlag::WebhookTriggers,
        LabsOverride {
            space_enabled,
            user_enabled: None,
        },
    )
}

/// The honest external endpoint URL for one Webhook Automation, or `None` for
/// a pure Local Space whose origin cannot receive an external request.
pub(crate) fn endpoint_url(
    deployment: DeploymentMode,
    browser_origin: &str,
    external_origin: Option<&str>,
    work: Id,
) -> Option<String> {
    let base = match deployment {
        DeploymentMode::Local => external_origin
            .map(|origin| origin.trim_end_matches('/'))
            .filter(|origin| !origin.is_empty())?,
        _ => {
            let origin = browser_origin.trim_end_matches('/');
            if origin.is_empty() {
                return None;
            }
            origin
        }
    };
    Some(format!(
        "{base}{}",
        neha_space_api::endpoints::hooks_by_automation_id(work)
    ))
}

/// Returns whether a Webhook Automation with this identifier exists, failing
/// as an opaque 404 when the flag is off or the Automation is not a Webhook.
pub(crate) fn lookup(env: &WebhookEnv<'_>, work: Id) -> Result<(), Refusal> {
    if !webhook_enabled(env) {
        return Err(Refusal::NotFound);
    }
    let state = env.state.read().map_err(|_| Refusal::Internal)?;
    let view = state.automation.get(&work).ok_or(Refusal::NotFound)?;
    if view.done || !matches!(view.trigger, AutomationTrigger::Webhook(_)) {
        return Err(Refusal::NotFound);
    }
    Ok(())
}

/// Authenticates one inbound HTTP request against its Automation's sealed
/// credential and extracts the deduplication key.
///
/// The caller must check `lookup` first, or accept that nonexistent
/// Automations answer `NotFound`. Query-string tokens are never consulted.
pub(crate) async fn authenticate(
    env: &WebhookEnv<'_>,
    work: Id,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<AuthenticatedWebhook, Refusal> {
    if !webhook_enabled(env) {
        return Err(Refusal::NotFound);
    }
    let view = {
        let state = env.state.read().map_err(|_| Refusal::Internal)?;
        state
            .automation
            .get(&work)
            .cloned()
            .ok_or(Refusal::NotFound)?
    };
    let AutomationTrigger::Webhook(webhook_trigger) = &view.trigger else {
        return Err(Refusal::NotFound);
    };
    if view.done {
        return Err(Refusal::NotFound);
    }
    let credential = webhook::load_credential(env.secrets, work)
        .await
        .map_err(|_| Refusal::Unauthorized)?
        .ok_or(Refusal::Unauthorized)?;
    let mode = webhook_trigger.auth_mode;
    if credential.credential_auth_mode() != mode {
        return Err(Refusal::Unauthorized);
    }
    let now = env.expiry.clock().now();
    match mode {
        WebhookAuthMode::Bearer => {
            let authorization =
                header_text(headers, "authorization").map_err(|_| Refusal::Unauthorized)?;
            if !credential.verify_bearer(authorization) {
                return Err(Refusal::Unauthorized);
            }
        }
        WebhookAuthMode::StandardWebhooks => {
            if credential
                .verify_standard_webhooks(headers, body, now)
                .is_err()
            {
                return Err(Refusal::Unauthorized);
            }
        }
    }
    let idempotency_key = if let Some(raw) = header_text(headers, "idempotency-key")
        .map_err(|_| Refusal::InvalidPayload("Idempotency-Key is not valid text".to_owned()))?
    {
        let key = raw.trim();
        validate_idempotency_key(key)?;
        Some(key.to_owned())
    } else if let Some(raw) = header_text(headers, "webhook-id")
        .map_err(|_| Refusal::InvalidPayload("webhook-id is not valid text".to_owned()))?
    {
        let key = raw.trim();
        if key.is_empty() {
            None
        } else {
            validate_idempotency_key(key)?;
            Some(key.to_owned())
        }
    } else {
        None
    };
    Ok(AuthenticatedWebhook {
        work: view,
        idempotency_key,
    })
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Refusal> {
    match headers.get(name) {
        Some(value) => value
            .to_str()
            .map(Some)
            .map_err(|_| Refusal::InvalidPayload("a header is not valid text".to_owned())),
        None => Ok(None),
    }
}

/// Checks a caller-provided deduplication key.
pub(crate) fn validate_idempotency_key(key: &str) -> Result<(), Refusal> {
    if key.is_empty()
        || key.len() > WEBHOOK_MAX_IDEMPOTENCY_KEY_LEN
        || !key.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    {
        return Err(Refusal::InvalidPayload(
            "an idempotency key is 1 to 128 printable ASCII characters".to_owned(),
        ));
    }
    Ok(())
}

/// The default content type a local command uses when it supplies text but
/// names none: plain text.
pub(crate) fn local_content_type(
    payload: Option<&str>,
    content_type: Option<&str>,
) -> Option<String> {
    match content_type {
        Some(value) => Some(value.to_owned()),
        None if payload.is_some_and(|text| !text.is_empty()) => Some("text/plain".to_owned()),
        None => None,
    }
}

fn normalize_delivery<'a>(
    payload: Option<&'a str>,
    content_type: Option<&str>,
) -> Result<(Option<&'a str>, Option<&'static str>), Refusal> {
    let payload = payload.filter(|text| !text.is_empty());
    if let Some(text) = payload
        && text.len() > WEBHOOK_BODY_LIMIT
    {
        return Err(Refusal::PayloadTooLarge);
    }
    let normalized = match content_type {
        Some(raw) => {
            let essence = raw
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            match essence.as_str() {
                "application/json" => Some("application/json"),
                "text/plain" => Some("text/plain"),
                "" => None,
                _ => return Err(Refusal::UnsupportedMediaType),
            }
        }
        None => None,
    };
    if let Some(text) = payload {
        let Some(kind) = normalized else {
            return Err(Refusal::UnsupportedMediaType);
        };
        if kind == "application/json" && serde_json::from_str::<Value>(text).is_err() {
            return Err(Refusal::InvalidPayload(
                "the payload is not valid JSON".to_owned(),
            ));
        }
    }
    Ok((payload, normalized))
}

fn external_fire_command(work: Id, at: Timestamp) -> Id {
    Id::from_deterministic(
        (at.as_microseconds().max(0) as u64) / 1_000,
        &[
            b"automation-webhook-fire",
            work.as_uuid().as_bytes(),
            &at.as_microseconds().to_le_bytes(),
        ],
    )
}

fn external_fire_fingerprint(work: Id, at: Timestamp) -> String {
    format!("automation-webhook-fire:{work}:{at}")
}

fn skip_command(work: Id, at: Timestamp) -> Id {
    Id::from_deterministic(
        (at.as_microseconds().max(0) as u64) / 1_000,
        &[
            b"automation-webhook-skip",
            work.as_uuid().as_bytes(),
            &at.as_microseconds().to_le_bytes(),
        ],
    )
}

fn skip_fingerprint(work: Id, at: Timestamp) -> String {
    format!("automation-webhook-skip:{work}:{at}")
}

/// Admits one validated delivery under the Automation decision lock.
///
/// The caller has already authenticated an HTTP request or checked the local
/// command's permission and feature flag. The payload and content type are
/// validated here so both paths share one rule.
pub(crate) async fn admit(
    env: &WebhookEnv<'_>,
    ops: &AutomationOps<'_>,
    work: Id,
    payload: Option<&str>,
    content_type: Option<&str>,
    idempotency_key: Option<&str>,
    owner: Owner<'_>,
) -> Result<WebhookAdmission, Refusal> {
    if !webhook_enabled(env) {
        return Err(Refusal::NotFound);
    }
    let (payload, content_type) = normalize_delivery(payload, content_type)?;
    if let Some(key) = idempotency_key {
        validate_idempotency_key(key)?;
    }
    let now = env.expiry.clock().now();
    let _decision = env.automation.lock.lock().await;
    let (view, space_paused) = {
        let state = env.state.read().map_err(|_| Refusal::Internal)?;
        let view = state
            .automation
            .get(&work)
            .cloned()
            .ok_or(Refusal::NotFound)?;
        if view.done || !matches!(view.trigger, AutomationTrigger::Webhook(_)) {
            return Err(Refusal::NotFound);
        }
        (view, state.automations_paused)
    };
    let secrets = env.secrets;
    let mut space_state = webhook::load_space_state(secrets)
        .await
        .map_err(|_| Refusal::Internal)?;
    let mut state = webhook::load_state(secrets, work)
        .await
        .map_err(|_| Refusal::Internal)?;
    let mut state_dirty = false;
    let mut space_dirty = false;

    // Expired queued payloads expire silently into automation history.
    let expired = state.prune(now);
    if !expired.is_empty() {
        state_dirty = true;
        for item in &expired {
            state.remove_dedup_scheduled(item.scheduled_at);
            let at = item.scheduled_at;
            ops.skip_webhook(
                work,
                at,
                AutomationSkipReason::Stale,
                Some("the queued Webhook delivery expired".to_owned()),
                skip_command(work, at),
                skip_fingerprint(work, at),
            )
            .await
            .map_err(|_| Refusal::Internal)?;
        }
    }
    if state.queued_count() == 0 && space_state.queued_works().contains(&work) {
        space_state.clear_queued(work);
        space_dirty = true;
    }

    // 24-hour idempotency wins over pause, rate, and queue refusals so an
    // upstream retry after a lost answer learns the first outcome.
    let mut reuse: Option<(Timestamp, Id)> = None;
    if let Some(key) = idempotency_key
        && let Some(entry) = state.dedup_for(key).cloned()
    {
        let occurrence = env
            .store
            .reader()
            .automation_occurrence(work, entry.scheduled_at)
            .await
            .map_err(|_| Refusal::Internal)?;
        let queued = state.queued_scheduled_at(entry.scheduled_at);
        if occurrence.firing.is_some() || occurrence.check_run.is_some() || queued {
            if state_dirty {
                webhook::save_state(secrets, work, &state)
                    .await
                    .map_err(|_| Refusal::Internal)?;
            }
            if space_dirty {
                webhook::save_space_state(secrets, &space_state)
                    .await
                    .map_err(|_| Refusal::Internal)?;
            }
            let run = occurrence
                .firing
                .as_ref()
                .and_then(|firing| match &firing.outcome {
                    AutomationOutcome::Started { run, .. } => Some(*run),
                    AutomationOutcome::Checked { run } => Some(*run),
                    AutomationOutcome::Skipped { .. } => None,
                });
            return Ok(WebhookAdmission {
                status: DeliveryStatus::Deduplicated,
                firing_id: entry.firing_id,
                outcome: occurrence.firing.map(|firing| firing.outcome),
                run,
                wake_bot: false,
            });
        }
        // The previous attempt claimed the key but never queued or fired
        // (for example the Space stopped mid-request). Reuse its occurrence so
        // the retry cannot start a second firing.
        state.remove_dedup(key);
        state_dirty = true;
        reuse = Some((entry.scheduled_at, entry.firing_id));
    }

    if space_paused || view.paused {
        if state_dirty {
            webhook::save_state(secrets, work, &state)
                .await
                .map_err(|_| Refusal::Internal)?;
        }
        if space_dirty {
            webhook::save_space_state(secrets, &space_state)
                .await
                .map_err(|_| Refusal::Internal)?;
        }
        return Err(Refusal::Paused(if space_paused {
            "all Automations in this Space are paused".to_owned()
        } else {
            "the Automation is paused".to_owned()
        }));
    }

    if let Err(retry_after_seconds) = space_state.check_rate(now) {
        if state_dirty {
            webhook::save_state(secrets, work, &state)
                .await
                .map_err(|_| Refusal::Internal)?;
        }
        if space_dirty {
            webhook::save_space_state(secrets, &space_state)
                .await
                .map_err(|_| Refusal::Internal)?;
        }
        return Err(Refusal::RateLimited {
            retry_after_seconds,
        });
    }
    space_dirty = true;
    if let Err(retry_after_seconds) = state.check_rate(now) {
        // The Space attempt already counted; persist it.
        webhook::save_space_state(secrets, &space_state)
            .await
            .map_err(|_| Refusal::Internal)?;
        if state_dirty {
            webhook::save_state(secrets, work, &state)
                .await
                .map_err(|_| Refusal::Internal)?;
        }
        return Err(Refusal::RateLimited {
            retry_after_seconds,
        });
    }
    state_dirty = true;

    let active = ops
        .active_automation_run_ids(Some(work))
        .await
        .map_err(|_| Refusal::Internal)?;
    let mut drained_started = false;
    if active.is_empty() && state.queued_count() > 0 {
        match drain_queued_head(env, ops, work, &view, &mut state, &mut space_state).await? {
            DrainHead::Started => drained_started = true,
            DrainHead::Paused => {
                webhook::save_state(secrets, work, &state)
                    .await
                    .map_err(|_| Refusal::Internal)?;
                webhook::save_space_state(secrets, &space_state)
                    .await
                    .map_err(|_| Refusal::Internal)?;
                return Err(Refusal::Paused("the Automation is paused".to_owned()));
            }
            DrainHead::Blocked | DrainHead::Empty => {}
        }
    }
    let queue_first = !active.is_empty() || drained_started || state.queued_count() > 0;

    if queue_first {
        return queue_or_refuse(
            env,
            ops,
            work,
            &view,
            &mut state,
            &mut space_state,
            state_dirty,
            space_dirty,
            reuse,
            payload,
            content_type,
            idempotency_key,
            now,
            drained_started,
        )
        .await;
    }

    let admission = ops
        .admission(&view, true, None, true)
        .await
        .map_err(|_| Refusal::Internal)?;
    match admission {
        Admission::Ready => {
            let (scheduled_at, firing_id) = match reuse {
                Some((at, id)) => (at, id),
                None => {
                    let at = state.allocate_scheduled_at(now);
                    (at, webhook_run_id(work, at))
                }
            };
            if let Some(key) = idempotency_key {
                state.insert_dedup(
                    key.to_owned(),
                    DedupEntry {
                        firing_id,
                        scheduled_at,
                        expires_at: Timestamp::from_microseconds(
                            now.as_microseconds()
                                .saturating_add(24 * 60 * 60 * 1_000_000),
                        )
                        .unwrap_or(Timestamp::UNIX_EPOCH),
                    },
                );
            }
            if state.queued_count() == 0 {
                space_state.clear_queued(work);
            }
            // Record the claim before firing so a restart between the two
            // still answers a retry as the same occurrence.
            webhook::save_state(secrets, work, &state)
                .await
                .map_err(|_| Refusal::Internal)?;
            webhook::save_space_state(secrets, &space_state)
                .await
                .map_err(|_| Refusal::Internal)?;
            let (command, fingerprint, result_user) = match &owner {
                Owner::External => (
                    external_fire_command(work, scheduled_at),
                    external_fire_fingerprint(work, scheduled_at),
                    None,
                ),
                Owner::Local {
                    command,
                    fingerprint,
                    user,
                } => (*command, (*fingerprint).to_owned(), Some(*user)),
            };
            let result = ops
                .fire_webhook(
                    work,
                    scheduled_at,
                    command,
                    fingerprint,
                    result_user,
                    WebhookInput {
                        payload,
                        content_type,
                        delivery_id: idempotency_key,
                    },
                )
                .await
                .map_err(|_| Refusal::Internal)?;
            match result {
                FireResult::Fired(outcome @ AutomationOutcome::Started { run, .. }) => {
                    Ok(WebhookAdmission {
                        status: DeliveryStatus::Accepted,
                        firing_id: run,
                        outcome: Some(outcome),
                        run: Some(run),
                        wake_bot: true,
                    })
                }
                FireResult::Fired(AutomationOutcome::Skipped { reason, detail }) => {
                    if let Some(key) = idempotency_key {
                        state.remove_dedup(key);
                        webhook::save_state(secrets, work, &state)
                            .await
                            .map_err(|_| Refusal::Internal)?;
                    }
                    Err(skip_refusal(reason, detail))
                }
                FireResult::Fired(outcome) => Ok(WebhookAdmission {
                    status: DeliveryStatus::Accepted,
                    firing_id,
                    outcome: Some(outcome),
                    run: None,
                    wake_bot: drained_started,
                }),
                FireResult::Check(_) => Err(Refusal::Internal),
            }
        }
        Admission::Skip(reason @ AutomationSkipReason::Active, _) => {
            // The same Automation started a Run between the active-read and
            // admission; queue this delivery behind it.
            let _ = reason;
            queue_or_refuse(
                env,
                ops,
                work,
                &view,
                &mut state,
                &mut space_state,
                state_dirty,
                space_dirty,
                reuse,
                payload,
                content_type,
                idempotency_key,
                now,
                drained_started,
            )
            .await
        }
        Admission::Skip(reason, detail) => {
            refuse_admission(
                env,
                ops,
                work,
                &mut state,
                &mut space_state,
                state_dirty,
                space_dirty,
                reuse,
                reason,
                detail,
                now,
                false,
            )
            .await
        }
        Admission::PauseAndSkip => {
            refuse_admission(
                env,
                ops,
                work,
                &mut state,
                &mut space_state,
                state_dirty,
                space_dirty,
                reuse,
                AutomationSkipReason::Paused,
                None,
                now,
                true,
            )
            .await
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DrainHead {
    Started,
    Blocked,
    Paused,
    Empty,
}

async fn drain_queued_head(
    env: &WebhookEnv<'_>,
    ops: &AutomationOps<'_>,
    work: Id,
    view: &AutomationView,
    state: &mut webhook::WebhookState,
    space_state: &mut webhook::WebhookSpaceState,
) -> Result<DrainHead, Refusal> {
    let secrets = env.secrets;
    while let Some(item) = state.front().cloned() {
        let admission = ops
            .admission(view, true, None, true)
            .await
            .map_err(|_| Refusal::Internal)?;
        match admission {
            Admission::Ready => {
                let command = external_fire_command(work, item.scheduled_at);
                let fingerprint = external_fire_fingerprint(work, item.scheduled_at);
                let result = ops
                    .fire_webhook(
                        work,
                        item.scheduled_at,
                        command,
                        fingerprint,
                        None,
                        WebhookInput {
                            payload: item.payload.as_deref(),
                            content_type: item.content_type.as_deref(),
                            delivery_id: item.delivery_id.as_deref(),
                        },
                    )
                    .await
                    .map_err(|_| Refusal::Internal)?;
                match result {
                    FireResult::Fired(AutomationOutcome::Skipped { reason, .. }) => {
                        state.pop_front();
                        // The occurrence was refused after admission (for example
                        // it went stale while queued); a replay of its key must
                        // not report the skipped firing as a successful delivery.
                        if let Some(delivery_id) = item.delivery_id.as_deref() {
                            state.remove_dedup(delivery_id);
                        }
                        state.remove_dedup_scheduled(item.scheduled_at);
                        if state.is_empty() {
                            space_state.clear_queued(work);
                        } else {
                            space_state.mark_queued(work);
                        }
                        webhook::save_state(secrets, work, state)
                            .await
                            .map_err(|_| Refusal::Internal)?;
                        let paused_now = reason == AutomationSkipReason::Paused
                            || env.state.read().is_ok_and(|current| {
                                current.automations_paused
                                    || current
                                        .automation
                                        .get(&work)
                                        .is_some_and(|automation| automation.paused)
                            });
                        if paused_now {
                            return Ok(DrainHead::Paused);
                        }
                        if reason == AutomationSkipReason::Stale {
                            continue;
                        }
                        return Ok(if state.is_empty() {
                            DrainHead::Empty
                        } else {
                            DrainHead::Blocked
                        });
                    }
                    FireResult::Fired(_) | FireResult::Check(_) => {
                        state.pop_front();
                        if state.is_empty() {
                            space_state.clear_queued(work);
                        } else {
                            space_state.mark_queued(work);
                        }
                        webhook::save_state(secrets, work, state)
                            .await
                            .map_err(|_| Refusal::Internal)?;
                        return Ok(DrainHead::Started);
                    }
                }
            }
            Admission::PauseAndSkip => {
                ops.pause_and_skip_webhook(
                    work,
                    item.scheduled_at,
                    skip_command(work, item.scheduled_at),
                    skip_fingerprint(work, item.scheduled_at),
                )
                .await
                .map_err(|_| Refusal::Internal)?;
                state.pop_front();
                if let Some(delivery_id) = item.delivery_id.as_deref() {
                    state.remove_dedup(delivery_id);
                }
                state.remove_dedup_scheduled(item.scheduled_at);
                if state.is_empty() {
                    space_state.clear_queued(work);
                } else {
                    space_state.mark_queued(work);
                }
                webhook::save_state(secrets, work, state)
                    .await
                    .map_err(|_| Refusal::Internal)?;
                return Ok(DrainHead::Paused);
            }
            Admission::Skip(_, _) => {
                space_state.mark_queued(work);
                return Ok(DrainHead::Blocked);
            }
        }
    }
    space_state.clear_queued(work);
    Ok(DrainHead::Empty)
}

#[allow(clippy::too_many_arguments)]
async fn queue_or_refuse(
    env: &WebhookEnv<'_>,
    ops: &AutomationOps<'_>,
    work: Id,
    _view: &AutomationView,
    state: &mut webhook::WebhookState,
    space_state: &mut webhook::WebhookSpaceState,
    state_dirty: bool,
    space_dirty: bool,
    reuse: Option<(Timestamp, Id)>,
    payload: Option<&str>,
    content_type: Option<&str>,
    idempotency_key: Option<&str>,
    now: Timestamp,
    drained_started: bool,
) -> Result<WebhookAdmission, Refusal> {
    let secrets = env.secrets;
    if state.queued_count() >= WEBHOOK_QUEUE_CAPACITY as u32 {
        let skipped_at = reuse
            .map(|(at, _)| at)
            .unwrap_or_else(|| state.allocate_scheduled_at(now));
        if space_state.queued_works().contains(&work) {
            // keep the index as it is
        } else if state.queued_count() > 0 {
            space_state.mark_queued(work);
        }
        webhook::save_state(secrets, work, state)
            .await
            .map_err(|_| Refusal::Internal)?;
        webhook::save_space_state(secrets, space_state)
            .await
            .map_err(|_| Refusal::Internal)?;
        let _ = (state_dirty, space_dirty);
        ops.skip_webhook(
            work,
            skipped_at,
            AutomationSkipReason::Throttled,
            Some("the Webhook queue is full".to_owned()),
            skip_command(work, skipped_at),
            skip_fingerprint(work, skipped_at),
        )
        .await
        .map_err(|_| Refusal::Internal)?;
        return Err(Refusal::RateLimited {
            retry_after_seconds: 60,
        });
    }
    let (scheduled_at, firing_id) = match reuse {
        Some((at, id)) => (at, id),
        None => {
            let at = state.allocate_scheduled_at(now);
            (at, webhook_run_id(work, at))
        }
    };
    let delivery = QueuedDelivery {
        scheduled_at,
        firing_id,
        payload: payload.map(str::to_owned),
        content_type: content_type.map(str::to_owned),
        delivery_id: idempotency_key.map(str::to_owned),
        accepted_at: now,
    };
    if !state.enqueue(delivery) {
        return Err(Refusal::RateLimited {
            retry_after_seconds: 60,
        });
    }
    if let Some(key) = idempotency_key {
        state.insert_dedup(
            key.to_owned(),
            DedupEntry {
                firing_id,
                scheduled_at,
                expires_at: Timestamp::from_microseconds(
                    now.as_microseconds()
                        .saturating_add(24 * 60 * 60 * 1_000_000),
                )
                .unwrap_or(Timestamp::UNIX_EPOCH),
            },
        );
    }
    space_state.mark_queued(work);
    // Persist the index first: a crash may leave an index entry with no
    // queued payload (harmless), never a payload the startup drain cannot see.
    webhook::save_space_state(secrets, space_state)
        .await
        .map_err(|_| Refusal::Internal)?;
    webhook::save_state(secrets, work, state)
        .await
        .map_err(|_| Refusal::Internal)?;
    let _ = (state_dirty, space_dirty);
    Ok(WebhookAdmission {
        status: DeliveryStatus::Queued,
        firing_id,
        outcome: None,
        run: None,
        wake_bot: drained_started,
    })
}

#[allow(clippy::too_many_arguments)]
async fn refuse_admission(
    env: &WebhookEnv<'_>,
    ops: &AutomationOps<'_>,
    work: Id,
    state: &mut webhook::WebhookState,
    space_state: &mut webhook::WebhookSpaceState,
    _state_dirty: bool,
    _space_dirty: bool,
    reuse: Option<(Timestamp, Id)>,
    reason: AutomationSkipReason,
    detail: Option<String>,
    now: Timestamp,
    pause: bool,
) -> Result<WebhookAdmission, Refusal> {
    let secrets = env.secrets;
    let skipped_at = reuse
        .map(|(at, _)| at)
        .unwrap_or_else(|| state.allocate_scheduled_at(now));
    state.remove_dedup_scheduled(skipped_at);
    webhook::save_state(secrets, work, state)
        .await
        .map_err(|_| Refusal::Internal)?;
    webhook::save_space_state(secrets, space_state)
        .await
        .map_err(|_| Refusal::Internal)?;
    if pause {
        ops.pause_and_skip_webhook(
            work,
            skipped_at,
            skip_command(work, skipped_at),
            skip_fingerprint(work, skipped_at),
        )
        .await
        .map_err(|_| Refusal::Internal)?;
        return Err(skip_refusal(AutomationSkipReason::Paused, None));
    }
    ops.skip_webhook(
        work,
        skipped_at,
        reason,
        detail.clone(),
        skip_command(work, skipped_at),
        skip_fingerprint(work, skipped_at),
    )
    .await
    .map_err(|_| Refusal::Internal)?;
    Err(skip_refusal(reason, detail))
}

fn skip_refusal(reason: AutomationSkipReason, detail: Option<String>) -> Refusal {
    match reason {
        AutomationSkipReason::Paused
        | AutomationSkipReason::BotUnavailable
        | AutomationSkipReason::AccountDisabled => {
            Refusal::Paused(detail.unwrap_or_else(|| "the Automation cannot run now".to_owned()))
        }
        AutomationSkipReason::QuotaExceeded => Refusal::RateLimited {
            retry_after_seconds: 3_600,
        },
        AutomationSkipReason::Throttled
        | AutomationSkipReason::Active
        | AutomationSkipReason::Stale => Refusal::RateLimited {
            retry_after_seconds: 60,
        },
    }
}

/// Drains queued Webhook deliveries that can start now.
///
/// The caller must hold the Automation decision lock.
pub(crate) async fn drain(env: &WebhookEnv<'_>, ops: &AutomationOps<'_>) -> Result<(), Refusal> {
    if !webhook_enabled(env) {
        return Ok(());
    }
    let secrets = env.secrets;
    let mut space_state = webhook::load_space_state(secrets)
        .await
        .map_err(|_| Refusal::Internal)?;
    let initial_queued = space_state.queued.clone();
    let mut works = space_state.queued_works();
    if works.is_empty() {
        return Ok(());
    }
    works.sort_unstable();
    works.dedup();
    let now = env.expiry.clock().now();
    for work in works {
        let view = {
            let state = env.state.read().map_err(|_| Refusal::Internal)?;
            state.automation.get(&work).cloned()
        };
        let Some(view) = view else {
            // The Automation is gone: drop its sealed state and index entry.
            webhook::clear_automation(secrets, work)
                .await
                .map_err(|_| Refusal::Internal)?;
            space_state.clear_queued(work);
            continue;
        };
        if view.done || !matches!(view.trigger, AutomationTrigger::Webhook(_)) {
            webhook::clear_automation(secrets, work)
                .await
                .map_err(|_| Refusal::Internal)?;
            space_state.clear_queued(work);
            continue;
        }
        let space_paused = env
            .state
            .read()
            .map_err(|_| Refusal::Internal)?
            .automations_paused;
        let mut state = webhook::load_state(secrets, work)
            .await
            .map_err(|_| Refusal::Internal)?;
        let expired = state.prune(now);
        for item in &expired {
            state.remove_dedup_scheduled(item.scheduled_at);
            let at = item.scheduled_at;
            ops.skip_webhook(
                work,
                at,
                AutomationSkipReason::Stale,
                Some("the queued Webhook delivery expired".to_owned()),
                skip_command(work, at),
                skip_fingerprint(work, at),
            )
            .await
            .map_err(|_| Refusal::Internal)?;
        }
        if state.queued_count() == 0 {
            if !expired.is_empty() {
                webhook::save_state(secrets, work, &state)
                    .await
                    .map_err(|_| Refusal::Internal)?;
            }
            space_state.clear_queued(work);
            continue;
        }
        if space_paused || view.paused {
            if !expired.is_empty() {
                webhook::save_state(secrets, work, &state)
                    .await
                    .map_err(|_| Refusal::Internal)?;
            }
            continue;
        }
        let active = ops
            .active_automation_run_ids(Some(work))
            .await
            .map_err(|_| Refusal::Internal)?;
        if !active.is_empty() {
            if !expired.is_empty() {
                webhook::save_state(secrets, work, &state)
                    .await
                    .map_err(|_| Refusal::Internal)?;
            }
            space_state.mark_queued(work);
            continue;
        }
        let outcome =
            drain_queued_head(env, ops, work, &view, &mut state, &mut space_state).await?;
        if !expired.is_empty() && matches!(outcome, DrainHead::Blocked) {
            webhook::save_state(secrets, work, &state)
                .await
                .map_err(|_| Refusal::Internal)?;
        }
        // Only one Run per Automation; the rest wait for its finish.
    }
    if space_state.queued != initial_queued {
        webhook::save_space_state(secrets, &space_state)
            .await
            .map_err(|_| Refusal::Internal)?;
    }
    Ok(())
}

/// Returns whether the stored Webhook credential (if any) matches `auth_mode`.
///
/// An absent credential matches any mode so a same-mode update before secret
/// issuance preserves queued deliveries and deduplication state; a corrupted or
/// unreadable credential fails closed.
pub(crate) async fn credential_matches_auth_mode(
    secrets: &crate::secrets::Secrets,
    work: Id,
    auth_mode: WebhookAuthMode,
) -> bool {
    match webhook::load_credential(secrets, work).await {
        Ok(Some(credential)) => credential.credential_auth_mode() == auth_mode,
        Ok(None) => true,
        Err(_) => false,
    }
}

/// Returns whether the stored Webhook credential (if any) matches `auth_mode`,
/// reading through the Bot secrets port.
pub(crate) async fn bot_credential_matches_auth_mode(
    secrets: &dyn neha_bot::ports::BotSecrets,
    work: Id,
    auth_mode: WebhookAuthMode,
) -> bool {
    match secrets
        .get_named_secret(&webhook::credential_name(work))
        .await
    {
        Ok(Some(text)) => serde_json::from_str::<webhook::StoredWebhookCredential>(&text)
            .map(|credential| credential.credential_auth_mode() == auth_mode)
            .unwrap_or(false),
        Ok(None) => true,
        Err(_) => false,
    }
}

/// Drops one Automation's sealed Webhook state after removal or a trigger
/// change that invalidates it. The caller must hold the Automation lock.
pub(crate) async fn discard(env: &WebhookEnv<'_>, work: Id) {
    let _ = webhook::clear_automation(env.secrets, work).await;
}

/// Drops one Automation's sealed Webhook state through the Bot secrets port.
///
/// Bot tools run behind the Bot domain's secrets port rather than the Space's
/// secret store, so synchronous trigger/removal cleanup mirrors
/// [`crate::webhook::clear_automation`] over that port.
pub(crate) async fn discard_bot(
    secrets: &dyn neha_bot::ports::BotSecrets,
    work: Id,
) -> Result<(), ApiError> {
    let unavailable = || ApiError::internal("the Webhook state could not be cleared");
    secrets
        .delete_named_secret(&crate::webhook::credential_name(work))
        .await
        .map_err(|_| unavailable())?;
    secrets
        .delete_named_secret(&crate::webhook::state_name(work))
        .await
        .map_err(|_| unavailable())?;
    let space_name = crate::webhook::space_name();
    let Some(text) = secrets
        .get_named_secret(&space_name)
        .await
        .map_err(|_| unavailable())?
    else {
        return Ok(());
    };
    let mut space: crate::webhook::WebhookSpaceState =
        serde_json::from_str(&text).map_err(|_| unavailable())?;
    if space.queued.remove(&work) {
        let encoded = serde_json::to_string(&space).map_err(|_| unavailable())?;
        secrets
            .put_named_secret(&space_name, encoded.as_bytes())
            .await
            .map_err(|_| unavailable())?;
    }
    Ok(())
}

/// Whether a trigger update invalidates the existing Webhook credential and
/// state: only a same-mode Webhook-to-Webhook update keeps them.
pub(crate) fn update_invalidates_webhook(
    previous: Option<&AutomationTrigger>,
    next: &AutomationTrigger,
) -> bool {
    !matches!(
        (previous, next),
        (
            Some(AutomationTrigger::Webhook(previous)),
            AutomationTrigger::Webhook(next),
        ) if previous.auth_mode == next.auth_mode
    )
}

/// Builds the structured result of a local fire/test command.
pub(crate) fn command_result(user: Id, work: Id, admission: &WebhookAdmission) -> Value {
    match admission.status {
        DeliveryStatus::Accepted => {
            let outcome = admission
                .outcome
                .clone()
                .unwrap_or(AutomationOutcome::Skipped {
                    reason: AutomationSkipReason::Throttled,
                    detail: None,
                });
            json!({"user": user, "work": work, "outcome": outcome})
        }
        DeliveryStatus::Queued => json!({
            "user": user,
            "work": work,
            "firing_id": admission.firing_id,
            "status": "queued"
        }),
        DeliveryStatus::Deduplicated => json!({
            "user": user,
            "work": work,
            "firing_id": admission.firing_id,
            "status": "deduplicated"
        }),
    }
}

/// Records a local command's result when no Record event carried it.
pub(crate) async fn record_result(
    store: &ProjectedStore,
    command: Id,
    fingerprint: &str,
    user: Id,
    result: &Value,
) -> Result<(), ApiError> {
    store
        .record_command_result(command, fingerprint.to_owned(), user, result.clone())
        .await
        .map_err(|_| ApiError::internal("the Webhook command result could not be recorded"))
}

#[cfg(test)]
mod tests {
    use neha::flags::LabsScope;
    use neha::id::Id;
    use neha::record::{
        Author, AutomationTrigger, AutomationWebhook, EventDraft, EventKind, WebhookAuthMode,
    };
    use neha::time::Timestamp;
    use neha_record::state::{LabsOverrideRecord, StateCollections};
    use serde_json::json;

    use super::*;
    use crate::commands::fixtures::{TestSpace, account};
    use crate::webhook::{DedupEntry, QueuedDelivery, WebhookSpaceState, WebhookState};

    async fn webhook_fixture() -> (TestSpace, Id, Id, Id, Id) {
        let space = TestSpace::open().await;
        let owner = account(true);
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "webhook-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": owner.display_name, "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        {
            let mut state = space.state.write().unwrap();
            state.insert_labs_override(
                (LabsScope::Space, None, "webhook_triggers".to_owned()),
                LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let ops = space.plane.automation_ops();
        let work = ops
            .create(
                Id::new(),
                "webhook-create".to_owned(),
                bot,
                chat,
                owner.id,
                "External event".to_owned(),
                AutomationTrigger::Webhook(AutomationWebhook {
                    auth_mode: WebhookAuthMode::Bearer,
                }),
                "Summarize the event.".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap()
            .work;
        (space, owner.id, bot, chat, work)
    }

    #[tokio::test]
    async fn a_space_rate_refusal_still_persists_pruned_expired_queue_state() {
        let (space, _owner, _bot, _chat, work) = webhook_fixture().await;
        let ops = space.plane.automation_ops();
        let now = Timestamp::now();
        let expired_at =
            Timestamp::from_microseconds(now.as_microseconds() - 25 * 60 * 60 * 1_000_000).unwrap();
        let mut state = WebhookState::default();
        assert!(state.enqueue(QueuedDelivery {
            scheduled_at: expired_at,
            firing_id: neha_bot::automation::webhook_run_id(work, expired_at),
            payload: Some("expired payload".to_owned()),
            content_type: Some("text/plain".to_owned()),
            delivery_id: Some("expired-key".to_owned()),
            accepted_at: expired_at,
        }));
        crate::webhook::save_state(&space.plane.secrets, work, &state)
            .await
            .unwrap();
        let mut space_state = WebhookSpaceState {
            requests: vec![now; crate::webhook::WEBHOOK_SPACE_RATE_PER_MINUTE],
            ..WebhookSpaceState::default()
        };
        space_state.mark_queued(work);
        crate::webhook::save_space_state(&space.plane.secrets, &space_state)
            .await
            .unwrap();
        assert_eq!(
            crate::webhook::load_state(&space.plane.secrets, work)
                .await
                .unwrap()
                .queued_count(),
            1
        );

        let env = WebhookEnv::from_plane(&space.plane);
        let refused = admit(
            &env,
            &ops,
            work,
            Some("new payload"),
            Some("text/plain"),
            None,
            Owner::External,
        )
        .await;
        assert!(
            matches!(refused, Err(Refusal::RateLimited { .. })),
            "the full Space window refused the delivery: {refused:?}"
        );
        assert_eq!(
            crate::webhook::load_state(&space.plane.secrets, work)
                .await
                .unwrap()
                .queued_count(),
            0,
            "the pruned expired queue entry was persisted before returning 429"
        );
        assert!(
            !crate::webhook::load_space_state(&space.plane.secrets)
                .await
                .unwrap()
                .queued_works()
                .contains(&work),
            "the pruned work also left the Space queue index"
        );
    }

    #[tokio::test]
    async fn admit_drains_wedged_head_fifo_and_frees_a_full_queue_slot() {
        let (space, _owner, _bot, _chat, work) = webhook_fixture().await;
        let ops = space.plane.automation_ops();
        let now = space.plane.expiry.clock().now();
        let mut state = WebhookState::default();
        let mut times = Vec::new();
        for index in 0..WEBHOOK_QUEUE_CAPACITY {
            let at = Timestamp::from_microseconds(
                now.as_microseconds() - ((WEBHOOK_QUEUE_CAPACITY - index) as i64) * 1_000_000,
            )
            .unwrap();
            times.push(at);
            assert!(state.enqueue(QueuedDelivery {
                scheduled_at: at,
                firing_id: webhook_run_id(work, at),
                payload: Some(format!("delivery-{index}")),
                content_type: Some("text/plain".to_owned()),
                delivery_id: Some(format!("key-{index}")),
                accepted_at: at,
            }));
        }
        state.last_scheduled_at = times.last().copied();
        crate::webhook::save_state(&space.plane.secrets, work, &state)
            .await
            .unwrap();
        let mut space_state = WebhookSpaceState::default();
        space_state.mark_queued(work);
        crate::webhook::save_space_state(&space.plane.secrets, &space_state)
            .await
            .unwrap();

        let env = WebhookEnv::from_plane(&space.plane);
        let admission = admit(
            &env,
            &ops,
            work,
            Some("delivery-5"),
            Some("text/plain"),
            Some("key-5"),
            Owner::External,
        )
        .await
        .expect("draining the head frees a queue slot for the incoming delivery");

        assert_eq!(admission.status, DeliveryStatus::Queued);
        assert!(
            admission.wake_bot,
            "starting the wedged head must wake the Bot"
        );
        let active = ops.active_automation_run_ids(Some(work)).await.unwrap();
        assert_eq!(active.len(), 1);
        let started_run = space.state.read().unwrap().runs[&active[0]].clone();
        assert_eq!(
            started_run.automation_scheduled_at,
            Some(times[0]),
            "the oldest queued delivery started first (FIFO)"
        );

        let saved = crate::webhook::load_state(&space.plane.secrets, work)
            .await
            .unwrap();
        let remaining: Vec<Option<String>> = saved
            .queue
            .iter()
            .map(|item| item.payload.clone())
            .collect();
        assert_eq!(
            remaining,
            vec![
                Some("delivery-1".to_owned()),
                Some("delivery-2".to_owned()),
                Some("delivery-3".to_owned()),
                Some("delivery-4".to_owned()),
                Some("delivery-5".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn pause_and_skip_pauses_the_automation_in_admit() {
        let (space, _owner, _bot, chat, work) = webhook_fixture().await;
        space.state.write().unwrap().chats.remove(&chat);
        let ops = space.plane.automation_ops();
        let env = WebhookEnv::from_plane(&space.plane);

        let err = admit(
            &env,
            &ops,
            work,
            Some("payload"),
            Some("text/plain"),
            Some("key-pause"),
            Owner::External,
        )
        .await
        .unwrap_err();

        assert!(
            matches!(err, Refusal::Paused(_)),
            "expected Paused: {err:?}"
        );
        assert!(
            space.state.read().unwrap().automation[&work].paused,
            "PauseAndSkip must pause the Automation in Hot state"
        );
        let history = space
            .plane
            .store
            .reader()
            .automation_history(work, 10)
            .await
            .unwrap()
            .unwrap_or_default();
        assert_eq!(history.len(), 1);
        assert!(matches!(
            history[0].outcome,
            AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Paused,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn pause_and_skip_pauses_the_automation_in_drain_and_keeps_subsequent_items() {
        let (space, _owner, _bot, chat, work) = webhook_fixture().await;
        let ops = space.plane.automation_ops();
        let now = space.plane.expiry.clock().now();
        let t0 = Timestamp::from_microseconds(now.as_microseconds() - 2_000_000).unwrap();
        let t1 = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
        let expires =
            Timestamp::from_microseconds(now.as_microseconds() + 24 * 60 * 60 * 1_000_000).unwrap();
        let mut state = WebhookState::default();
        for (at, payload, key) in [(t0, "first", "k0"), (t1, "second", "k1")] {
            let firing_id = webhook_run_id(work, at);
            assert!(state.enqueue(QueuedDelivery {
                scheduled_at: at,
                firing_id,
                payload: Some(payload.to_owned()),
                content_type: Some("text/plain".to_owned()),
                delivery_id: Some(key.to_owned()),
                accepted_at: at,
            }));
            state.insert_dedup(
                key.to_owned(),
                DedupEntry {
                    firing_id,
                    scheduled_at: at,
                    expires_at: expires,
                },
            );
        }
        crate::webhook::save_state(&space.plane.secrets, work, &state)
            .await
            .unwrap();
        let mut space_state = WebhookSpaceState::default();
        space_state.mark_queued(work);
        crate::webhook::save_space_state(&space.plane.secrets, &space_state)
            .await
            .unwrap();

        space.state.write().unwrap().chats.remove(&chat);
        let env = WebhookEnv::from_plane(&space.plane);
        {
            let _decision = space.plane.automation.lock.lock().await;
            drain(&env, &ops).await.unwrap();
        }

        assert!(
            space.state.read().unwrap().automation[&work].paused,
            "PauseAndSkip during drain must pause the Automation"
        );
        let saved = crate::webhook::load_state(&space.plane.secrets, work)
            .await
            .unwrap();
        assert_eq!(saved.queued_count(), 1);
        assert_eq!(saved.front().unwrap().payload.as_deref(), Some("second"));
        assert!(saved.dedup_for("k0").is_none());
        assert!(saved.dedup_for("k1").is_some());
        assert!(
            crate::webhook::load_space_state(&space.plane.secrets)
                .await
                .unwrap()
                .queued_works()
                .contains(&work)
        );
        let history = space
            .plane
            .store
            .reader()
            .automation_history(work, 10)
            .await
            .unwrap()
            .unwrap_or_default();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].scheduled_at, t0);
        assert!(matches!(
            history[0].outcome,
            AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Paused,
                ..
            }
        ));
    }
}
