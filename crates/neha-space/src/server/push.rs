//! Browser push status and subscription endpoints.
//!
//! `crate::push` owns subscription storage, live-session filtering, and mute state.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use neha::id::Id;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ApiError, Authed, SpaceServer};

impl SpaceServer {
    /// Notifies one owner's live browser sessions that a Local Computer they
    /// own needs Neha updated before it can keep working.
    ///
    /// The owner's Space-wide notification mute suppresses it. It writes no
    /// record event and fabricates no Attention item: the push only opens
    /// Settings -> Computers.
    pub(crate) async fn notify_computer_update(
        &self,
        owner: Id,
        computer: Id,
        name: &str,
        target_version: &str,
        target_build_id: Option<&str>,
    ) -> bool {
        let allowed = self
            .state
            .read()
            .map(|state| crate::push::computer_update_notice_allowed(&state, owner))
            .unwrap_or(false);
        if !allowed {
            return false;
        }
        let Ok(live) = self.live_session_ids(owner).await else {
            return false;
        };
        if live.is_empty() {
            return false;
        }
        self.push
            .notify_computer_update(
                owner,
                &live,
                computer,
                name,
                target_version,
                target_build_id,
            )
            .await
    }
}

#[derive(Serialize)]
pub(super) struct PushStatusBody {
    key: String,
    /// The signed-in User's recorded Space-wide mute.
    muted: bool,
    /// The deployment Push Relay base URL, when the deployment offers one.
    #[serde(skip_serializing_if = "Option::is_none")]
    relay_url: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct PushSubscribeBody {
    endpoint: String,
    keys: PushSubscribeKeys,
}

#[derive(Deserialize)]
pub(super) struct PushSubscribeKeys {
    p256dh: String,
    auth: String,
}

#[derive(Deserialize)]
pub(super) struct PushUnsubscribeBody {
    endpoint: String,
}

/// Returns the VAPID public key and the User's mute, when push is configured.
pub(super) async fn push_status(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<PushStatusBody>, ApiError> {
    let status = server
        .push
        .status()
        .await
        .ok_or_else(|| ApiError::unavailable("notifications are not configured"))?;

    let muted = server
        .state
        .read()
        .map(|state| state.muted(account.id, neha::record::NotificationScope::Space))
        .map_err(|_| ApiError::internal("state lock"))?;

    Ok(Json(PushStatusBody {
        key: status.key,
        muted,
        relay_url: status.relay_url,
    }))
}

/// Stores one browser's subscription for the signed-in account.
pub(super) async fn push_subscribe(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
    Json(body): Json<PushSubscribeBody>,
) -> Result<Json<Value>, ApiError> {
    // Subscription pruning is Space-wide, so the live set must include every
    // Member's Host Sessions rather than only the registering Account's.
    let live = server.all_live_session_ids().await?;
    server
        .push
        .subscribe(
            account.id,
            session.id,
            body.endpoint,
            body.keys.p256dh,
            body.keys.auth,
            Some(&live),
        )
        .await
        .map_err(push_error)?;

    Ok(Json(serde_json::json!({"subscribed": true})))
}

/// Forgets one browser's subscription for the signed-in account.
pub(super) async fn push_unsubscribe(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Json(body): Json<PushUnsubscribeBody>,
) -> Result<Json<Value>, ApiError> {
    server
        .push
        .unsubscribe(account.id, &body.endpoint)
        .await
        .map_err(push_error)?;

    Ok(Json(serde_json::json!({"subscribed": false})))
}

fn push_error(error: crate::push::SubscribeError) -> ApiError {
    match error {
        crate::push::SubscribeError::Invalid(message) => ApiError::invalid_argument(message),
        crate::push::SubscribeError::TooMany => ApiError::conflict(error.message()),
        crate::push::SubscribeError::Store => ApiError::internal(error.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::PushStatusBody;

    #[test]
    fn cross_runtime_push_status_golden_matches_the_wire_shape() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../neha/fixtures/cross-runtime-parity.json"
        ))
        .expect("cross-runtime parity fixture must be valid JSON");
        let expected: serde_json::Value = serde_json::from_str(
            fixture["json_payloads"]["relay_push_status"]
                .as_str()
                .expect("relay_push_status string"),
        )
        .expect("relay_push_status JSON");
        let body = PushStatusBody {
            key: "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY".to_owned(),
            muted: false,
            relay_url: Some("https://relay.example.com/api/push-relay".to_owned()),
        };
        assert_eq!(
            serde_json::to_value(&body).expect("serialize push status"),
            expected
        );
    }
}
