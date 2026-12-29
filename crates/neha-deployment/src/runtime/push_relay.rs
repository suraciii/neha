//! The Push Relay background loop: bound collection, telemetry, and the
//! cross-Pod PostgreSQL `LISTEN`/`NOTIFY` listener.
//!
//! One task per Host Pod runs this loop only when the Host serves the Control
//! Plane and the Push Relay is enabled. The loop refreshes the relay's bounded
//! queues every [`PUSH_RELAY_TICK`], and on PostgreSQL it also waits on
//! `neha_push_relay`; a notification wakes that Pod's SSE streams immediately
//! while the periodic tick keeps a dropped connection self-healing.

use std::time::Duration;

/// How often the relay collects stale channels, expired messages, and
/// refreshes the queued-message gauge.
pub(crate) const PUSH_RELAY_TICK: Duration = Duration::from_secs(30);

/// Capped exponential reconnect backoff for the PostgreSQL `LISTEN` loop.
///
/// Reconnect delay advances whenever a connection attempt fails or a newly
/// connected listener drops before proving sustained health, and resets only
/// after receiving a notification or surviving a maintenance tick while
/// connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PushRelayBackoff {
    current: Duration,
}

impl PushRelayBackoff {
    pub(crate) const INITIAL: Duration = Duration::from_secs(1);
    pub(crate) const MAX: Duration = Duration::from_secs(30);

    pub(crate) const fn new() -> Self {
        Self {
            current: Self::INITIAL,
        }
    }

    /// Returns the delay to wait before the next reconnect attempt and advances
    /// the subsequent delay up to [`Self::MAX`].
    pub(crate) fn next_delay(&mut self) -> Duration {
        let delay = self.current;
        self.current = self.current.saturating_mul(2).min(Self::MAX);
        delay
    }

    /// Resets the backoff after the listener proved sustained health.
    pub(crate) fn mark_healthy(&mut self) {
        self.current = Self::INITIAL;
    }
}

#[cfg(test)]
mod backoff_tests {
    use super::*;

    #[test]
    fn connect_then_immediate_drop_grows_until_capped_and_health_resets() {
        let mut backoff = PushRelayBackoff::new();
        let expected = [1, 2, 4, 8, 16, 30, 30];
        for secs in expected {
            // Connecting alone does not reset the backoff; each immediate drop
            // schedules the next capped exponential delay.
            assert_eq!(backoff.next_delay(), Duration::from_secs(secs));
        }

        // Receiving a notification or surviving a sustained tick resets to 1s.
        backoff.mark_healthy();
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
        assert_eq!(backoff.next_delay(), Duration::from_secs(2));
    }
}

#[cfg(all(test, feature = "postgres"))]
mod tests {
    use std::time::Duration;

    use neha::id::Id;
    use neha_host::Config;
    use neha_host::store::HostStore;
    use neha_space::config::Storage;
    use tempfile::tempdir;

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
        let directory = tempdir().unwrap();
        let hosting = crate::Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.test".to_owned(),
                origin: "https://neha.test".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let cp = &hosting.cp;
        let account = cp
            .store()
            .create_local_account(&format!("relay-{}", Id::new()), "Relay", "hash", false, 1)
            .await
            .unwrap();
        let token = [4_u8; 32];
        let session = cp
            .store()
            .create_session(account.id, "browser", "Phone", &token)
            .await
            .unwrap();
        let now = neha_host::control_plane::push_relay::relay_now();
        let neha_host::store::push_relay::CreatePushRelayChannel::Created {
            channel_id,
            stream_token,
        } = cp
            .store()
            .create_push_relay_channel(account.id, Some(session.id), None, now)
            .await
            .unwrap()
        else {
            panic!("expected channel creation to succeed");
        };
        let accepted = cp
            .store()
            .enqueue_push_relay_message(&channel_id, &[8_u8; 32], "aes128gcm", 60, now)
            .await
            .unwrap();
        assert!(matches!(
            accepted,
            neha_host::store::push_relay::PushAccepted::Stored { .. }
        ));

        let mut listener = cp
            .maintenance()
            .connect_push_relay_wakes()
            .await
            .expect("the Postgres listener connects");
        cp.store().notify_push_relay(&channel_id).await.unwrap();
        let mut received = None;
        for _ in 0..20 {
            if let Ok(Some(payload)) =
                tokio::time::timeout(Duration::from_millis(50), listener.recv()).await
            {
                received = Some(payload);
                break;
            }
        }
        assert_eq!(
            received.as_deref(),
            Some(channel_id.as_str()),
            "NOTIFY neha_push_relay wakes the listener with the channel id"
        );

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
        let (channels, _) = cp
            .maintenance()
            .maintain_push_relay(now + 10)
            .await
            .unwrap();
        assert!(channels >= 1);

        pool.close().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }
}
