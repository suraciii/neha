use std::time::Duration;

use crate::client::StartedPairing;

use super::wait_for_remote_approval_with_sleep;

/// Serves a poll that fails once, reports pending once, then approves.
async fn flaky_pairing() -> String {
    use std::sync::{Arc, Mutex};

    use axum::Json;
    use axum::Router;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::response::{IntoResponse as _, Response};
    use axum::routing::post;

    async fn poll(
        State(polls): State<Arc<Mutex<usize>>>,
        Json(_): Json<serde_json::Value>,
    ) -> Response {
        let mut polls = polls.lock().unwrap();
        *polls += 1;
        match *polls {
            1 => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            2 => Json(serde_json::json!({"state": "pending"})).into_response(),
            _ => Json(serde_json::json!({
                "state": "approved",
                "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
            }))
            .into_response(),
        }
    }

    let app = Router::new()
        .route("/api/computers/pair/{device}", post(poll))
        .with_state(Arc::new(Mutex::new(0_usize)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the fake Space listens");
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    base
}

#[tokio::test]
async fn a_transient_poll_failure_is_retried_until_approval() {
    let space = flaky_pairing().await;
    let started = StartedPairing {
        device: "device-1".to_owned(),
        code: "ABCDEFGH".to_owned(),
        expires_in: 30,
        interval: 1,
    };

    let mut sleeps = Vec::new();
    let approved = wait_for_remote_approval_with_sleep(&space, &started, "poll-secret", |wait| {
        sleeps.push(wait);
        std::future::ready(())
    })
    .await
    .expect("a failed poll must not lose a later approval");

    assert_eq!(approved, "01890a5d-ac96-774b-bcce-b302099a8057");
    assert_eq!(sleeps, [Duration::from_secs(1), Duration::from_secs(1)]);
}
