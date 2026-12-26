//! The Push Relay background loop: bound collection, telemetry, and the
//! cross-Pod PostgreSQL `LISTEN`/`NOTIFY` listener.
//!
//! One task per Host Pod runs this loop only when the Host serves the Control
//! Plane and the Push Relay is enabled. The loop refreshes the relay's bounded
//! queues every [`PUSH_RELAY_TICK`], and on PostgreSQL it also waits on
//! `neha_push_relay`; a notification wakes that Pod's SSE streams immediately
//! while the periodic tick keeps a dropped connection self-healing.

use std::time::Duration;

use neha_host::control_plane::push_relay::PG_NOTIFY_CHANNEL;

/// How often the relay collects stale channels, expired messages, and
/// refreshes the queued-message gauge.
pub(crate) const PUSH_RELAY_TICK: Duration = Duration::from_secs(30);

/// The PostgreSQL notification listener, or a no-op on SQLite.
pub(crate) struct PushRelayListener {
    #[cfg(feature = "postgres")]
    listener: Option<sqlx::postgres::PgListener>,
}

impl PushRelayListener {
    /// Connects to the deployment's control pool and listens for relay wakes.
    ///
    /// Returns a listener whose `poll` is a no-op on a SQLite deployment or
    /// when PostgreSQL is unreachable; the next tick retries the connection.
    pub(crate) async fn connect(store: &neha_host::store::HostStore) -> Option<Self> {
        #[cfg(feature = "postgres")]
        {
            let pool = store.control_pool()?;
            match sqlx::postgres::PgListener::connect_with(&pool).await {
                Ok(mut listener) => match listener.listen(PG_NOTIFY_CHANNEL).await {
                    Ok(()) => Some(Self {
                        listener: Some(listener),
                    }),
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.push_relay.listen_failed",
                            error = %error,
                            "the Push Relay listener could not subscribe; short polling covers delivery"
                        );
                        None
                    }
                },
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.push_relay.listener_connect_failed",
                        error = %error,
                        "the Push Relay listener could not connect; short polling covers delivery"
                    );
                    None
                }
            }
        }
        #[cfg(not(feature = "postgres"))]
        {
            let _ = store;
            None
        }
    }

    /// Returns whether this listener still holds a live subscribed connection.
    pub(crate) fn is_connected(&self) -> bool {
        #[cfg(feature = "postgres")]
        {
            self.listener.is_some()
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }

    /// Waits for one notification and returns whether one arrived.
    ///
    /// The wait is cancel-safe, so the caller can race it with its tick and
    /// shutdown signal in a `select!`. A lost connection is dropped and
    /// reported as `false`, so the next tick reconnects while every open SSE
    /// stream still rechecks its backlog on its own short interval.
    pub(crate) async fn recv(&mut self) -> bool {
        #[cfg(feature = "postgres")]
        {
            let Some(listener) = self.listener.as_mut() else {
                return false;
            };
            match listener.try_recv().await {
                Ok(Some(_notification)) => true,
                Ok(None) => {
                    // A dropped connection was closed by sqlx; this loop drops
                    // the listener and reconnects on its next tick.
                    self.listener = None;
                    false
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.push_relay.listen_failed",
                        error = %error,
                        "the Push Relay listener will reconnect"
                    );
                    self.listener = None;
                    false
                }
            }
        }
        #[cfg(not(feature = "postgres"))]
        {
            std::future::pending::<bool>().await
        }
    }
}

#[cfg(all(test, feature = "postgres"))]
mod tests {
    use std::time::Duration;

    use neha::id::Id;
    use neha_host::store::HostStore;

    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn postgres_notify_wakes_the_listener_and_maintenance_collects_relay_rows() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control = neha_record_sql::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let store = HostStore::open_postgres_with_control((*pool).clone(), control.clone())
            .await
            .unwrap();
        let account = store
            .create_local_account(&format!("relay-{}", Id::new()), "Relay", "hash", false, 1)
            .await
            .unwrap();
        let token = [4_u8; 32];
        let session = store
            .create_session(account.id, "browser", "Phone", &token)
            .await
            .unwrap();
        let now = neha_host::control_plane::push_relay::relay_now();
        let (channel_id, stream_token) = store
            .create_push_relay_channel(account.id, Some(session.id), None, now)
            .await
            .unwrap()
            .unwrap();
        let accepted = store
            .enqueue_push_relay_message(&channel_id, &[8_u8; 32], "aes128gcm", 60, now)
            .await
            .unwrap();
        assert!(matches!(
            accepted,
            neha_host::store::push_relay::PushAccepted::Stored { .. }
        ));

        let mut listener = PushRelayListener::connect(&store)
            .await
            .expect("the Postgres listener connects");
        store.notify_push_relay(&channel_id).await.unwrap();
        let mut received = false;
        for _ in 0..20 {
            if tokio::time::timeout(Duration::from_millis(50), listener.recv())
                .await
                .unwrap_or(false)
            {
                received = true;
                break;
            }
        }
        assert!(received, "NOTIFY neha_push_relay wakes the listener");

        // Another Host instance sees the same ciphertext and can ack it.
        let second = HostStore::open_postgres_with_control((*pool).clone(), control)
            .await
            .unwrap();
        let messages = second
            .push_relay_messages_for_channels(std::slice::from_ref(&channel_id), now + 1, 50)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            second
                .authenticate_push_relay_channel(&channel_id, &stream_token, now + 1)
                .await
                .unwrap()
                .unwrap()
                .account_id,
            account.id
        );
        assert_eq!(
            second
                .ack_push_relay_messages(&channel_id, &[messages[0].id.clone()])
                .await
                .unwrap(),
            1
        );

        // Maintenance collects an idle channel and expired messages across
        // instances, and refreshes the telemetry gauge.
        second
            .expire_push_relay_channel_for_test(
                &channel_id,
                now - neha_host::store::push_relay::CHANNEL_INACTIVE_NANOS - 1,
            )
            .await
            .unwrap();
        let (channels, _) = store.maintain_push_relay(now + 10).await.unwrap();
        assert!(channels >= 1);

        pool.close().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }
}
