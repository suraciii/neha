//! The in-memory tunnel registry and per-session stream plumbing.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use yamux::Stream;

/// One request from a public connection to open a Yamux stream.
pub(super) struct OpenRequest {
    /// Where the driver answers with the new stream or its failure.
    pub reply: oneshot::Sender<Result<Stream, String>>,
}

/// The registry's handle to one live tunnel session.
#[derive(Clone)]
pub(super) struct SessionHandle {
    /// Monotonic session identity, used to remove only this session's entry.
    pub id: u64,
    /// The subdomain label this tunnel serves.
    pub slug: String,
    /// The token that authenticated this tunnel, when auth mode is `token`.
    pub token_key: Option<String>,
    /// Requests the session driver to open a stream.
    pub open: mpsc::Sender<OpenRequest>,
    /// Bounds the tunnel's simultaneous streams.
    pub streams: Arc<Semaphore>,
    /// Tells the session task to stop (replaced, or shutting down).
    pub cancel: watch::Sender<bool>,
}

/// Why a new tunnel was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RegisterError {
    /// The process reached `limits.max_tunnels`.
    GlobalLimit,
    /// The invite token reached its `max_active_tunnels`.
    TokenLimit,
    /// The relay has started shutting down.
    ShuttingDown,
}

/// The live tunnels keyed by slug.
#[derive(Default)]
pub(super) struct Registry {
    sessions: HashMap<String, SessionHandle>,
    next_id: u64,
    shutting_down: bool,
}

impl Registry {
    /// Registers one authenticated tunnel.
    ///
    /// Reconnecting under the same slug replaces the old handle atomically and
    /// does not count twice against either the token's or the process's cap.
    /// The replaced handle is returned so its cancellation runs after the lock
    /// is released.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn register(
        &mut self,
        slug: String,
        token: Option<(String, usize)>,
        max_tunnels: usize,
        max_streams: usize,
        open: mpsc::Sender<OpenRequest>,
        cancel: watch::Sender<bool>,
    ) -> Result<(u64, Option<SessionHandle>), RegisterError> {
        if self.shutting_down {
            return Err(RegisterError::ShuttingDown);
        }
        let token_key = token.as_ref().map(|(key, _)| key.clone());
        if let Some((key, max_active)) = &token {
            let active = self
                .sessions
                .values()
                .filter(|session| {
                    session.token_key.as_deref() == Some(key.as_str()) && session.slug != slug
                })
                .count();
            if active >= *max_active {
                return Err(RegisterError::TokenLimit);
            }
        }
        if !self.sessions.contains_key(&slug) && self.sessions.len() >= max_tunnels {
            return Err(RegisterError::GlobalLimit);
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let handle = SessionHandle {
            id,
            slug: slug.clone(),
            token_key,
            open,
            streams: Arc::new(Semaphore::new(max_streams)),
            cancel,
        };
        let replaced = self.sessions.insert(slug, handle);
        Ok((id, replaced))
    }

    /// Removes the entry only while it still belongs to `id`.
    pub(super) fn remove_if_current(&mut self, slug: &str, id: u64) -> bool {
        let matches = self
            .sessions
            .get(slug)
            .is_some_and(|session| session.id == id);
        if matches {
            self.sessions.remove(slug);
        }
        matches
    }

    /// Returns the live handle for one slug.
    pub(super) fn get(&self, slug: &str) -> Option<SessionHandle> {
        self.sessions.get(slug).cloned()
    }

    /// Returns whether a slug currently has a tunnel.
    pub(super) fn is_online(&self, slug: &str) -> bool {
        self.sessions.contains_key(slug)
    }

    /// Signals every live tunnel to end and returns how many were signalled.
    pub(super) fn cancel_all(&mut self) -> usize {
        let sessions: Vec<SessionHandle> =
            self.sessions.drain().map(|(_, handle)| handle).collect();
        let count = sessions.len();
        for session in sessions {
            let _ = session.cancel.send(true);
        }
        count
    }

    /// Stops new tunnel registrations from replacing live sessions.
    pub(super) fn begin_shutdown(&mut self) {
        self.shutting_down = true;
    }

    /// Returns whether shutdown has begun.
    pub(super) fn is_shutting_down(&self) -> bool {
        self.shutting_down
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_pair() -> (mpsc::Sender<OpenRequest>, mpsc::Receiver<OpenRequest>) {
        mpsc::channel(4)
    }

    #[test]
    fn reconnecting_the_same_slug_replaces_without_spending_the_token_limit() {
        let mut registry = Registry::default();
        let (open, _open_rx) = open_pair();
        let (cancel, _cancel_rx) = watch::channel(false);
        let (id1, replaced) = registry
            .register(
                "abcdefghijklmnop".to_owned(),
                Some(("token".to_owned(), 1)),
                8,
                64,
                open,
                cancel,
            )
            .unwrap();
        assert!(replaced.is_none());

        let (open, _open_rx) = open_pair();
        let (cancel, _cancel_rx) = watch::channel(false);
        let (id2, replaced) = registry
            .register(
                "abcdefghijklmnop".to_owned(),
                Some(("token".to_owned(), 1)),
                8,
                64,
                open,
                cancel,
            )
            .unwrap();
        assert_ne!(id1, id2);
        assert_eq!(replaced.expect("the old session").id, id1);
        assert_eq!(registry.sessions.len(), 1);
        assert!(!registry.remove_if_current("abcdefghijklmnop", id1));
        assert!(registry.remove_if_current("abcdefghijklmnop", id2));
        assert_eq!(registry.sessions.len(), 0);
    }

    #[test]
    fn token_and_global_limits_refuse_new_slugs() {
        let mut registry = Registry::default();
        let register = |registry: &mut Registry, slug: &str, token: Option<(String, usize)>| {
            let (open, _open_rx) = open_pair();
            let (cancel, _cancel_rx) = watch::channel(false);
            registry.register(slug.to_owned(), token, 1, 64, open, cancel)
        };
        assert!(register(&mut registry, "aaaaaaaaaaaaaaaa", Some(("t".to_owned(), 2))).is_ok());
        assert_eq!(
            register(&mut registry, "bbbbbbbbbbbbbbbb", Some(("t".to_owned(), 2))).err(),
            Some(RegisterError::GlobalLimit)
        );
        // A second token has the same process cap; lift the global cap with a
        // fresh registry to prove the per-token cap independently.
        let mut registry = Registry::default();
        let register = |registry: &mut Registry, slug: &str, token: Option<(String, usize)>| {
            let (open, _open_rx) = open_pair();
            let (cancel, _cancel_rx) = watch::channel(false);
            registry.register(slug.to_owned(), token, 8, 64, open, cancel)
        };
        assert!(register(&mut registry, "aaaaaaaaaaaaaaaa", Some(("t".to_owned(), 1))).is_ok());
        assert_eq!(
            register(&mut registry, "bbbbbbbbbbbbbbbb", Some(("t".to_owned(), 1))).err(),
            Some(RegisterError::TokenLimit)
        );
        assert!(
            register(
                &mut registry,
                "bbbbbbbbbbbbbbbb",
                Some(("other".to_owned(), 1))
            )
            .is_ok()
        );
        assert!(register(&mut registry, "cccccccccccccccc", None).is_ok());
    }

    #[test]
    fn cancelling_all_signals_every_session() {
        let mut registry = Registry::default();
        let mut receivers = Vec::new();
        for slug in ["aaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbb"] {
            let (open, _open_rx) = open_pair();
            let (cancel, cancel_rx) = watch::channel(false);
            registry
                .register(slug.to_owned(), None, 8, 64, open, cancel)
                .unwrap();
            receivers.push(cancel_rx);
        }
        assert_eq!(registry.cancel_all(), 2);
        assert_eq!(registry.sessions.len(), 0);
        for receiver in receivers {
            assert!(*receiver.borrow());
        }
    }

    #[test]
    fn shutdown_refuses_a_reconnect_without_replacing_the_live_session() {
        let mut registry = Registry::default();
        let (open, _open_rx) = open_pair();
        let (cancel, cancel_rx) = watch::channel(false);
        let (id, replaced) = registry
            .register("aaaaaaaaaaaaaaaa".to_owned(), None, 8, 64, open, cancel)
            .unwrap();
        assert!(replaced.is_none());

        registry.begin_shutdown();
        assert!(registry.is_shutting_down());
        let (open, _open_rx) = open_pair();
        let (cancel, _cancel_rx) = watch::channel(false);
        assert_eq!(
            registry
                .register("aaaaaaaaaaaaaaaa".to_owned(), None, 8, 64, open, cancel)
                .err(),
            Some(RegisterError::ShuttingDown)
        );
        assert_eq!(
            registry
                .sessions
                .get("aaaaaaaaaaaaaaaa")
                .map(|session| session.id),
            Some(id)
        );
        assert!(!*cancel_rx.borrow(), "the live session is not cancelled");
        assert_eq!(registry.cancel_all(), 1);
    }
}
