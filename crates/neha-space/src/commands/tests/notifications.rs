//! Recorded notification mutes.

use super::super::fixtures::{TestSpace, account};
use super::super::notifications::notification_mute;
use crate::error::ApiError;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, NotificationScope};
use serde_json::json;

/// A retried `notification_mute` replays its recorded answer to the User who
/// ran it. The receipt's actor authorizes the retry, so a result that carries
/// no owner marker still replays; before schema 78 such a retry was refused.
#[tokio::test]
async fn a_retried_notification_mute_replays_to_its_actor() {
    let space = TestSpace::open().await;
    let user = account(true);
    space
        .record(
            Id::new(),
            "seed-notifications-owner",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(user.id),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
            json!({}),
        )
        .await;
    let command = Id::new();
    let context = space.context();
    let context = context.preferences_env();
    let fingerprint = || "mute:space:v1".to_owned();

    let first = notification_mute(
        &context,
        &user,
        command,
        fingerprint(),
        NotificationScope::Space,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        first.result,
        json!({"scope": {"kind": "space"}, "muted": true})
    );
    assert_eq!(
        first.result.get("user"),
        None,
        "the answer carries no replay-ownership marker"
    );
    let record = space.plane.store.command(command).await.unwrap().unwrap();
    assert_eq!(
        record.actor_id,
        Some(user.id),
        "the receipt names its actor"
    );
    let last_seq = space.plane.store.last_seq().await.unwrap();

    let again = notification_mute(
        &context,
        &user,
        command,
        fingerprint(),
        NotificationScope::Space,
        true,
    )
    .await
    .unwrap();
    assert_eq!(again.result, first.result, "the owner replays the answer");
    assert_eq!(again.events, Vec::new(), "a replay writes no events");
    assert_eq!(space.plane.store.last_seq().await.unwrap(), last_seq);

    let other = account(false);
    let refused: ApiError = notification_mute(
        &context,
        &other,
        command,
        fingerprint(),
        NotificationScope::Space,
        true,
    )
    .await
    .err()
    .expect("another User cannot read the mute");
    assert_eq!(refused.code(), ErrorCode::Forbidden);
}
