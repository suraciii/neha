//! Invite-token-authenticated backend for the optional standalone Push Relay.
//!
//! Channel management and stream/poll/ack credentials reuse the shared
//! `neha-push-relay` HTTP/SSE handlers and pure in-memory bounded mailbox;
//! invite tokens come from the existing `relay.toml`/`tokens.toml` store.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::http::HeaderMap;
use neha_push_relay::{
    BackendFuture, CreatePushRelayChannel, MemoryPushRelay, PushAccepted, PushRelay, PushRelayAuth,
    PushRelayBackend, PushRelayChannelStatus, PushRelayDelete, PushRelayError, PushRelayMessage,
    bearer_credential, single_authorization,
};

use crate::config::{TokenAuthError, TokenStore};

/// The standalone relay's Push Relay backend.
#[derive(Clone)]
pub(crate) struct RelayPushBackend {
    origin: String,
    relay_url: String,
    tokens: Arc<TokenStore>,
    store: Arc<MemoryPushRelay>,
    runtime: Arc<PushRelay>,
    seen_token_revision: Arc<AtomicU64>,
}

impl RelayPushBackend {
    /// Builds the backend for one configured relay origin.
    pub(crate) fn new(
        origin: String,
        relay_url: String,
        tokens: Arc<TokenStore>,
        store: Arc<MemoryPushRelay>,
        runtime: Arc<PushRelay>,
    ) -> Self {
        Self {
            origin,
            relay_url,
            tokens,
            store,
            runtime,
            seen_token_revision: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Drops Push Relay channels owned by invite tokens removed from
    /// the latest published `tokens.toml` snapshot and wakes their open SSE
    /// streams.
    ///
    /// Reads only the in-memory token snapshot; the background refresh task
    /// calls this after each successful `tokens.toml` refresh.
    pub(crate) fn prune_revoked_channels(&self) -> Result<(), PushRelayError> {
        let seen = self.seen_token_revision.load(Ordering::Acquire);
        let Some((revision, active_owners)) = self
            .tokens
            .reload_active_keys_since(seen)
            .map_err(token_auth_error)?
        else {
            return Ok(());
        };
        let removed = self.store.retain_owners(&active_owners);
        self.seen_token_revision
            .fetch_max(revision, Ordering::AcqRel);
        for channel_id in removed {
            self.runtime.wake_channel_revoked(&channel_id);
        }
        Ok(())
    }

    /// Fails closed while the latest token refresh could not read
    /// `tokens.toml`, reading only the in-memory snapshot.
    fn ensure_tokens_available(&self) -> Result<(), PushRelayError> {
        self.tokens.check_available().map_err(token_auth_error)
    }

    /// Periodic maintenance over bounded in-memory state: drops idle channels
    /// and expired ciphertexts without touching the filesystem.
    pub(crate) fn gc(&self, now: i64) {
        self.store.prune_expired(now);
    }
}

fn token_auth_error(error: TokenAuthError) -> PushRelayError {
    match error {
        TokenAuthError::Unavailable(_) => {
            PushRelayError::service_unavailable("the token store is unavailable")
        }
        TokenAuthError::Missing => PushRelayError::unauthorized("an invite token is required"),
        TokenAuthError::Invalid => PushRelayError::forbidden("the invite token is not valid"),
    }
}

impl PushRelayBackend for RelayPushBackend {
    type Caller = String;

    fn check_origin(&self, headers: &HeaderMap) -> Result<(), PushRelayError> {
        let mut origins = headers.get_all(axum::http::header::ORIGIN).iter();
        let Some(first) = origins.next() else {
            return Ok(());
        };
        let Ok(origin) = first.to_str() else {
            return Err(PushRelayError::forbidden(
                "the request did not come from this deployment",
            ));
        };
        if origins.next().is_some() {
            return Err(PushRelayError::forbidden(
                "the request did not come from this deployment",
            ));
        }
        if origin.trim_end_matches('/') == self.origin {
            Ok(())
        } else {
            Err(PushRelayError::forbidden(
                "the request did not come from this deployment",
            ))
        }
    }

    fn relay_url(&self) -> String {
        self.relay_url.clone()
    }

    fn authenticate_management<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> BackendFuture<'a, Result<String, PushRelayError>> {
        Box::pin(async move {
            let token = match single_authorization(headers)? {
                Some(header) => Some(bearer_credential(header)?),
                None => None,
            };
            self.tokens
                .authenticate(token)
                .map(|identity| {
                    identity
                        .map(|identity| identity.key)
                        .unwrap_or_else(|| "off".to_owned())
                })
                .map_err(token_auth_error)
        })
    }

    fn create_channel<'a>(
        &'a self,
        caller: String,
        now: i64,
    ) -> BackendFuture<'a, Result<CreatePushRelayChannel, PushRelayError>> {
        Box::pin(async move {
            self.tokens
                .with_active_owner(&caller, || self.store.create_channel(&caller, now))
                .map_err(token_auth_error)
        })
    }

    fn delete_channel_for_token<'a>(
        &'a self,
        channel_id: &'a str,
        token: &'a str,
    ) -> BackendFuture<'a, Result<PushRelayDelete, PushRelayError>> {
        Box::pin(async move {
            self.ensure_tokens_available()?;
            Ok(self.store.delete_channel_for_token(channel_id, token))
        })
    }

    fn delete_channel_for_caller<'a>(
        &'a self,
        channel_id: &'a str,
        caller: String,
    ) -> BackendFuture<'a, Result<PushRelayDelete, PushRelayError>> {
        Box::pin(async move { Ok(self.store.delete_channel_for_owner(channel_id, &caller)) })
    }

    fn authenticate_channel<'a>(
        &'a self,
        channel_id: &'a str,
        stream_token: &'a str,
        now: i64,
    ) -> BackendFuture<'a, Result<Option<PushRelayAuth>, PushRelayError>> {
        Box::pin(async move {
            self.ensure_tokens_available()?;
            Ok(self
                .store
                .authenticate_channel(channel_id, stream_token, now))
        })
    }

    fn channel_status<'a>(
        &'a self,
        channel_id: &'a str,
        now: i64,
    ) -> BackendFuture<'a, Result<PushRelayChannelStatus, PushRelayError>> {
        Box::pin(async move {
            self.ensure_tokens_available()?;
            Ok(self.store.channel_status(channel_id, now))
        })
    }

    fn enqueue_message<'a>(
        &'a self,
        channel_id: &'a str,
        payload: &'a [u8],
        encoding: &'a str,
        ttl: i64,
        now: i64,
    ) -> BackendFuture<'a, Result<PushAccepted, PushRelayError>> {
        Box::pin(async move {
            self.ensure_tokens_available()?;
            Ok(self
                .store
                .enqueue_message(channel_id, payload, encoding, ttl, now))
        })
    }

    fn touch_channels<'a>(
        &'a self,
        channel_ids: &'a [String],
        now: i64,
    ) -> BackendFuture<'a, Result<usize, PushRelayError>> {
        Box::pin(async move {
            self.ensure_tokens_available()?;
            Ok(self.store.touch_channels(channel_ids, now))
        })
    }

    fn messages_for_channels<'a>(
        &'a self,
        channel_ids: &'a [String],
        now: i64,
        limit_per_channel: usize,
    ) -> BackendFuture<'a, Result<Vec<PushRelayMessage>, PushRelayError>> {
        Box::pin(async move {
            self.ensure_tokens_available()?;
            Ok(self
                .store
                .messages_for_channels(channel_ids, now, limit_per_channel))
        })
    }

    fn ack_batch<'a>(
        &'a self,
        batch: &'a [(String, Vec<String>)],
    ) -> BackendFuture<'a, Result<usize, PushRelayError>> {
        Box::pin(async move {
            self.ensure_tokens_available()?;
            Ok(self.store.ack_batch(batch))
        })
    }

    fn after_push<'a>(
        &'a self,
        _channel_id: &'a str,
    ) -> BackendFuture<'a, Result<(), PushRelayError>> {
        Box::pin(async move { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, generate_token};
    use axum::http::StatusCode;
    use neha_push_relay::relay_now;
    use std::time::SystemTime;

    fn backend_with_tokens_file(
        path: &std::path::Path,
    ) -> (RelayPushBackend, Arc<TokenStore>, Arc<MemoryPushRelay>) {
        let mut config = Config::new("relay.test").unwrap();
        config.token = None;
        config.tokens_file = Some(path.to_path_buf());
        let tokens = Arc::new(TokenStore::new(&config).unwrap());
        let store = Arc::new(MemoryPushRelay::new());
        let backend = RelayPushBackend::new(
            "https://relay.test".to_owned(),
            "https://relay.test/api/push-relay".to_owned(),
            Arc::clone(&tokens),
            Arc::clone(&store),
            Arc::new(PushRelay::with_enabled(true)),
        );
        (backend, tokens, store)
    }

    #[tokio::test]
    async fn push_hot_path_reads_the_published_token_snapshot_without_reloading_tokens_toml() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.toml");
        let token_a = generate_token("alice", 2).unwrap();
        std::fs::write(&path, &token_a.entry).unwrap();
        let (backend, tokens, store) = backend_with_tokens_file(&path);
        let now = relay_now();
        let owner = tokens
            .authenticate(Some(&token_a.token))
            .unwrap()
            .unwrap()
            .key;
        let CreatePushRelayChannel::Created {
            channel_id,
            stream_token,
        } = backend.create_channel(owner.clone(), now).await.unwrap()
        else {
            panic!("the token can create a channel");
        };
        let accepted = backend
            .enqueue_message(&channel_id, b"ciphertext", "aes128gcm", 300, now)
            .await
            .unwrap();
        assert!(matches!(accepted, PushAccepted::Stored { .. }));

        // Make tokens.toml invalid with a fresh mtime. The request path must
        // keep serving from the published snapshot without touching the file.
        std::fs::write(&path, "not valid toml = [").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(1))
            .unwrap();
        let messages = backend
            .messages_for_channels(std::slice::from_ref(&channel_id), now, 10)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].channel_id, channel_id);
        assert_eq!(store.channel_count(), 1);

        // A failed refresh fails token-mode calls closed.
        assert!(matches!(
            tokens.refresh(),
            Err(TokenAuthError::Unavailable(_))
        ));
        let error = backend
            .messages_for_channels(std::slice::from_ref(&channel_id), now, 10)
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);

        // A later successful refresh revokes the removed owner's channel.
        let token_b = generate_token("bob", 2).unwrap();
        std::fs::write(&path, &token_b.entry).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(2))
            .unwrap();
        tokens.refresh().unwrap();
        backend.prune_revoked_channels().unwrap();
        // A creation that authenticated just before revocation cannot leave
        // an orphan channel after the background sweep.
        assert!(backend.create_channel(owner, now).await.is_err());
        assert_eq!(store.channel_count(), 0);
        assert!(
            backend
                .authenticate_channel(&channel_id, &stream_token, now)
                .await
                .unwrap()
                .is_none()
        );
    }
}
