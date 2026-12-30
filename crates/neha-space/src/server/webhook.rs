//! The external Webhook ingress: `POST /hooks/v1/{automation_id}`.
//!
//! The endpoint is deliberately cookie-less and session-less. It authenticates
//! one Automation's own credential, caps the body at 64 KiB, and then hands the
//! delivery to the shared admission path that also serves the local CLI.

use std::sync::Arc;

use axum::extract::{Path, Request, State};
use axum::http::header::{
    ALLOW, CACHE_CONTROL, CONTENT_TYPE, HeaderValue, RETRY_AFTER, SET_COOKIE,
};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use serde_json::{Value, json};

use crate::commands::webhook::{self, DeliveryStatus, Owner, Refusal};
use crate::webhook::WEBHOOK_BODY_LIMIT;

use super::SpaceServer;

/// Receives one external webhook delivery for an Automation.
pub(super) async fn trigger(
    State(server): State<Arc<SpaceServer>>,
    Path(rest): Path<String>,
    request: Request,
) -> Response {
    let Some(work) = rest.parse::<Id>().ok() else {
        return not_found();
    };
    if request.method() != Method::POST {
        let mut response = json_status(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({"error": "method_not_allowed"}),
        );
        response
            .headers_mut()
            .insert(ALLOW, HeaderValue::from_static("POST"));
        return response;
    }
    let env = webhook::WebhookEnv::from_plane(&server.plane);
    if webhook::lookup(&env, work).is_err() {
        return not_found();
    }
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let bytes = match axum::body::to_bytes(body, WEBHOOK_BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(error) => {
            if error.to_string().to_ascii_lowercase().contains("length") {
                return json_status(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({"error": "payload_too_large"}),
                );
            }
            return json_status(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_payload", "message": "the request body could not be read"}),
            );
        }
    };
    let authenticated = match webhook::authenticate(&env, work, &headers, &bytes).await {
        Ok(authenticated) => authenticated,
        Err(refusal) => return refusal_response(refusal),
    };
    let Ok(body_text) = std::str::from_utf8(&bytes) else {
        return json_status(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_payload", "message": "the payload is not valid UTF-8"}),
        );
    };
    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let automation_ops = server.plane.automation_ops();
    let admission = match webhook::admit(
        &env,
        &automation_ops,
        work,
        Some(body_text),
        content_type.as_deref(),
        authenticated.idempotency_key.as_deref(),
        Owner::External,
    )
    .await
    {
        Ok(admission) => admission,
        Err(refusal) => return refusal_response(refusal),
    };
    if admission.status == DeliveryStatus::Accepted {
        server
            .runs
            .enqueue_deps(&server.run_deps(), authenticated.work.bot);
    }
    let status = match admission.status {
        DeliveryStatus::Accepted => "accepted",
        DeliveryStatus::Queued => "queued",
        DeliveryStatus::Deduplicated => "deduplicated",
    };
    let http_status = if admission.status == DeliveryStatus::Deduplicated {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    json_status(
        http_status,
        json!({"firing_id": admission.firing_id, "status": status}),
    )
}

/// The uniform 404 for every malformed or unknown path in the hook namespace.
pub(super) async fn missing() -> Response {
    not_found()
}

fn not_found() -> Response {
    json_status(StatusCode::NOT_FOUND, json!({"error": "not_found"}))
}

fn json_status(status: StatusCode, value: Value) -> Response {
    let mut response = (status, axum::Json(value)).into_response();
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.remove(SET_COOKIE);
    response
}

fn refusal_response(refusal: Refusal) -> Response {
    let mut response = match refusal {
        Refusal::NotFound => not_found(),
        Refusal::Unauthorized => {
            json_status(StatusCode::UNAUTHORIZED, json!({"error": "unauthorized"}))
        }
        Refusal::Paused(message) => json_status(
            StatusCode::CONFLICT,
            json!({"error": "paused", "message": message}),
        ),
        Refusal::InvalidPayload(message) => json_status(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_payload", "message": message}),
        ),
        Refusal::UnsupportedMediaType => json_status(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!({"error": "unsupported_media_type"}),
        ),
        Refusal::PayloadTooLarge => json_status(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "payload_too_large"}),
        ),
        Refusal::RateLimited {
            retry_after_seconds,
        } => {
            let mut response = json_status(
                StatusCode::TOO_MANY_REQUESTS,
                json!({
                    "error": "rate_limited",
                    "retry_after_seconds": retry_after_seconds
                }),
            );
            if let Ok(value) = HeaderValue::from_str(&retry_after_seconds.to_string()) {
                response.headers_mut().insert(RETRY_AFTER, value);
            }
            return response;
        }
        Refusal::Internal => json_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "internal"}),
        ),
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().remove(SET_COOKIE);
    response
}
