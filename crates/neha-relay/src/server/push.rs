//! Invite-token-authenticated backend for the optional standalone Push Relay.
//!
//! Channel management and stream/poll/ack credentials reuse the shared
//! `neha-push-relay` HTTP/SSE handlers and pure in-memory bounded mailbox;
//! invite tokens come from the existing `relay.toml`/`tokens.toml` store.

use std::sync::Arc;

use axum::http::HeaderMap;
use neha_push_relay::{
    BackendFuture, CreatePushRelayChannel, MemoryPushRelay, PushAccepted, PushRelayAuth,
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
}

impl RelayPushBackend {
    /// Builds the backend for one configured relay origin.
    pub(crate) fn new(
        origin: String,
        relay_url: String,
        tokens: Arc<TokenStore>,
        store: Arc<MemoryPushRelay>,
    ) -> Self {
        Self {
            origin,
            relay_url,
            tokens,
            store,
        }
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
            match self.tokens.authenticate(token) {
                Ok(identity) => Ok(identity
                    .map(|identity| identity.key)
                    .unwrap_or_else(|| "off".to_owned())),
                Err(TokenAuthError::Missing) => {
                    Err(PushRelayError::unauthorized("an invite token is required"))
                }
                Err(TokenAuthError::Invalid) => {
                    Err(PushRelayError::forbidden("the invite token is not valid"))
                }
                Err(TokenAuthError::Unavailable(_)) => Err(PushRelayError::service_unavailable(
                    "the token store is unavailable",
                )),
            }
        })
    }

    fn create_channel<'a>(
        &'a self,
        caller: String,
        now: i64,
    ) -> BackendFuture<'a, Result<CreatePushRelayChannel, PushRelayError>> {
        Box::pin(async move { Ok(self.store.create_channel(&caller, now)) })
    }

    fn delete_channel_for_token<'a>(
        &'a self,
        channel_id: &'a str,
        token: &'a str,
    ) -> BackendFuture<'a, Result<PushRelayDelete, PushRelayError>> {
        Box::pin(async move { Ok(self.store.delete_channel_for_token(channel_id, token)) })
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
        Box::pin(async move { Ok(self.store.channel_status(channel_id, now)) })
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
        Box::pin(async move { Ok(self.store.touch_channels(channel_ids, now)) })
    }

    fn messages_for_channels<'a>(
        &'a self,
        channel_ids: &'a [String],
        now: i64,
        limit_per_channel: usize,
    ) -> BackendFuture<'a, Result<Vec<PushRelayMessage>, PushRelayError>> {
        Box::pin(async move {
            Ok(self
                .store
                .messages_for_channels(channel_ids, now, limit_per_channel))
        })
    }

    fn ack_batch<'a>(
        &'a self,
        batch: &'a [(String, Vec<String>)],
    ) -> BackendFuture<'a, Result<usize, PushRelayError>> {
        Box::pin(async move { Ok(self.store.ack_batch(batch)) })
    }

    fn after_push<'a>(
        &'a self,
        _channel_id: &'a str,
    ) -> BackendFuture<'a, Result<(), PushRelayError>> {
        Box::pin(async move { Ok(()) })
    }
}
