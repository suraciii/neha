//! Page previews: the Space brokers a rendered PNG of one Page to a client
//! that cannot open a Neha page, such as WeChat.
//!
//! The Space never renders HTML itself. When a caller needs a preview, this
//! module records a pending request; the Desktop shell's Local Space poller
//! fetches the Page's HTML with its own session cookie, renders it in a
//! hidden sandboxed Electron window, and POSTs the PNG back here. Results
//! live only in memory, keyed by the Page and its current version, and are
//! bounded in count and bytes.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, FailedToBufferBody, QueryRejection};
use axum::extract::{Path as PathParams, Query, State};
use axum::http::StatusCode;
use neha::error::ErrorCode;
use neha::id::Id;
use serde::Deserialize;
use serde::Serialize;
use tokio::sync::watch;

use crate::error::ApiError;
use crate::server::{Authed, SpaceServer};

/// The largest PNG preview the Desktop shell may return.
pub(crate) const MAX_PREVIEW_BYTES: usize = 2 * 1024 * 1024;
/// The most previews kept in memory.
const MAX_CACHED_PREVIEWS: usize = 32;
/// The total bytes all cached previews may occupy.
const MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;
/// How long a preview request waits for the Desktop shell.
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(6);

/// The rendered Page previews the Space has cached and requested.
pub(crate) struct PagePreviews {
    inner: Mutex<Inner>,
}

impl Default for PagePreviews {
    fn default() -> Self {
        Self::new()
    }
}

impl PagePreviews {
    /// Creates an empty preview broker.
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Returns the PNG preview of `page`'s current version, or `None` when no
    /// preview could be rendered in time.
    ///
    /// A cached preview returns immediately. Otherwise the request is made
    /// pending for the Desktop shell and this call waits up to six seconds for
    /// the POST that completes it. Several callers waiting for one version
    /// share the single pending request and all wake on the same result.
    pub(crate) async fn preview(
        &self,
        server: &crate::server::SpaceServer,
        page: neha::id::Id,
    ) -> Option<bytes::Bytes> {
        let view = match server.store.reader().page_by_id(page).await {
            Ok(Some(view)) => view,
            Ok(None) | Err(_) => return None,
        };
        let key = (page, view.current_version);
        let receiver = {
            let mut inner = self.inner();
            if let Some(bytes) = inner.cache.get(&key) {
                return Some(bytes.clone());
            }
            inner.request_pending(page, view.current_version, view.title)
        };
        self.wait_for(key, receiver, PREVIEW_TIMEOUT).await
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Waits for one pending request, abandoning it when the timeout passes.
    async fn wait_for(
        &self,
        key: (Id, u32),
        mut receiver: watch::Receiver<PreviewState>,
        timeout: Duration,
    ) -> Option<Bytes> {
        let result = tokio::time::timeout(timeout, async move {
            match receiver
                .wait_for(|state| !matches!(state, PreviewState::Waiting))
                .await
            {
                Ok(state) => match &*state {
                    PreviewState::Ready(bytes) => Some(bytes.clone()),
                    PreviewState::Waiting | PreviewState::Abandoned => None,
                },
                Err(_) => None,
            }
        })
        .await;
        match result {
            Ok(bytes) => bytes,
            Err(_) => {
                let mut inner = self.inner();
                // A POST may have completed the request just as the wait
                // timed out; a cached result still answers this caller.
                if let Some(bytes) = inner.cache.get(&key).cloned() {
                    return Some(bytes);
                }
                if let Some(pending) = inner.pending.remove(&key) {
                    pending.state.send_replace(PreviewState::Abandoned);
                }
                None
            }
        }
    }

    /// Returns the pending requests, oldest Page first, pruning expired ones.
    fn pending(&self) -> Vec<PendingPage> {
        let mut inner = self.inner();
        inner.prune_expired();
        let mut pages: Vec<PendingPage> = inner
            .pending
            .values()
            .map(|pending| PendingPage {
                page: pending.page,
                version: pending.version,
                title: pending.title.clone(),
                content_url: pending.content_url.clone(),
            })
            .collect();
        pages.sort_by_key(|page| (page.page, page.version));
        pages
    }

    /// Caches one rendered preview and wakes every waiter for that version.
    ///
    /// Returns `false` when the bytes exceed the preview limit.
    fn complete(&self, page: Id, version: u32, bytes: Bytes) -> bool {
        if bytes.len() > MAX_PREVIEW_BYTES {
            return false;
        }
        let mut inner = self.inner();
        let key = (page, version);
        inner.cache_insert(key, bytes.clone());
        if let Some(pending) = inner.pending.remove(&key) {
            pending.state.send_replace(PreviewState::Ready(bytes));
        }
        true
    }

    #[cfg(test)]
    fn cached(&self, page: Id, version: u32) -> Option<Bytes> {
        self.inner().cache.get(&(page, version)).cloned()
    }
}

/// One pending preview as the Desktop shell reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PendingPage {
    pub(crate) page: Id,
    pub(crate) version: u32,
    pub(crate) title: String,
    pub(crate) content_url: String,
}

/// The pending preview list the Desktop shell polls.
#[derive(Debug, Serialize)]
pub(crate) struct PendingPages {
    pages: Vec<PendingPage>,
}

/// The query one preview upload names.
#[derive(Deserialize)]
pub(crate) struct PreviewUploadQuery {
    version: u32,
}

/// The state one pending preview request broadcasts to its waiters.
enum PreviewState {
    Waiting,
    Ready(Bytes),
    Abandoned,
}

/// One pending render request shared by every waiter for its Page version.
struct Pending {
    page: Id,
    version: u32,
    title: String,
    content_url: String,
    deadline: Instant,
    state: watch::Sender<PreviewState>,
}

impl Pending {
    fn new(page: Id, version: u32, title: String) -> Self {
        let (state, _) = watch::channel(PreviewState::Waiting);
        Self {
            page,
            version,
            title,
            content_url: format!("/api/pages/{page}/content?v={version}"),
            deadline: Instant::now() + PREVIEW_TIMEOUT,
            state,
        }
    }
}

#[derive(Default)]
struct Inner {
    pending: HashMap<(Id, u32), Pending>,
    cache: HashMap<(Id, u32), Bytes>,
    /// Cache insertion order, oldest first.
    order: VecDeque<(Id, u32)>,
    cached_bytes: usize,
}

impl Inner {
    /// Records (or joins) the pending request for one Page version.
    fn request_pending(
        &mut self,
        page: Id,
        version: u32,
        title: String,
    ) -> watch::Receiver<PreviewState> {
        self.prune_expired();
        let stale: Vec<(Id, u32)> = self
            .pending
            .keys()
            .copied()
            .filter(|(pending_page, pending_version)| {
                *pending_page == page && *pending_version != version
            })
            .collect();
        for key in stale {
            if let Some(old) = self.pending.remove(&key) {
                old.state.send_replace(PreviewState::Abandoned);
            }
        }
        let pending = self
            .pending
            .entry((page, version))
            .or_insert_with(|| Pending::new(page, version, title));
        pending.state.subscribe()
    }

    fn prune_expired(&mut self) {
        let now = Instant::now();
        let expired: Vec<(Id, u32)> = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.deadline <= now)
            .map(|(key, _)| *key)
            .collect();
        for key in expired {
            if let Some(pending) = self.pending.remove(&key) {
                pending.state.send_replace(PreviewState::Abandoned);
            }
        }
    }

    fn cache_insert(&mut self, key: (Id, u32), bytes: Bytes) {
        if let Some(previous) = self.cache.insert(key, bytes.clone()) {
            self.cached_bytes -= previous.len();
            self.order.retain(|entry| *entry != key);
        }
        self.cached_bytes += bytes.len();
        self.order.push_back(key);
        while self.cache.len() > MAX_CACHED_PREVIEWS || self.cached_bytes > MAX_CACHED_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.cache.remove(&oldest) {
                self.cached_bytes -= removed.len();
            }
        }
    }
}

/// Lists the pending previews the signed-in User may read.
///
/// An idle Space returns an empty list, so the Desktop poller only wakes up
/// with work when some channel delivery needs a picture.
pub(crate) async fn pending(
    State(server): State<std::sync::Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Json<PendingPages>, ApiError> {
    let pages = server.page_previews.pending();
    let state = server
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let pages = pages
        .into_iter()
        .filter(|page| state.page_readable(page.page, account.id))
        .collect();
    Ok(Json(PendingPages { pages }))
}

/// Stores the PNG the Desktop shell rendered for one pending Page preview.
pub(crate) async fn upload(
    State(server): State<std::sync::Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(page): PathParams<String>,
    query: Result<Query<PreviewUploadQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, ApiError> {
    let page = page
        .parse::<Id>()
        .map_err(|_| ApiError::not_found("no such Page"))?;
    let Query(query) =
        query.map_err(|_| ApiError::invalid_argument("a Page preview needs a version"))?;
    let bytes = preview_body(body)?;
    let current = server
        .store
        .reader()
        .page_by_id(page)
        .await
        .map_err(|_| ApiError::internal("the Page could not be read"))?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.page_readable(page, account.id) {
            return Err(ApiError::not_found("no such Page"));
        }
    }
    // A preview always belongs to the version it was requested for; an older
    // capture must never hide the newer version.
    if current.current_version != query.version {
        return Err(ApiError::conflict("the Page has a newer version"));
    }
    if !server.page_previews.complete(page, query.version, bytes) {
        return Err(preview_too_large());
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Reads an uploaded preview body, refusing empty or oversized bytes.
fn preview_body(body: Result<Bytes, BytesRejection>) -> Result<Bytes, ApiError> {
    match body {
        Ok(bytes) => {
            if bytes.is_empty() {
                return Err(ApiError::invalid_argument(
                    "a Page preview must not be empty",
                ));
            }
            if bytes.len() > MAX_PREVIEW_BYTES {
                return Err(preview_too_large());
            }
            Ok(bytes)
        }
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            Err(preview_too_large())
        }
        Err(_) => Err(ApiError::invalid_argument(
            "the request body could not be read",
        )),
    }
}

fn preview_too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::InvalidArgument,
        "a Page preview must be at most 2 MiB",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\npreview";

    #[test]
    fn a_completed_preview_is_cached_and_no_longer_pending() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let receiver = previews
            .inner()
            .request_pending(page, 3, "Report".to_owned());
        let pending = previews.pending();
        assert_eq!(
            pending,
            vec![PendingPage {
                page,
                version: 3,
                title: "Report".to_owned(),
                content_url: format!("/api/pages/{page}/content?v=3"),
            }]
        );
        assert!(previews.complete(page, 3, Bytes::from_static(PNG)));
        assert!(previews.pending().is_empty());
        assert_eq!(previews.cached(page, 3), Some(Bytes::from_static(PNG)));
        assert_eq!(ready(&receiver), Some(Bytes::from_static(PNG)));
    }

    #[tokio::test(start_paused = true)]
    async fn every_waiter_for_one_version_receives_the_completed_preview() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let first = previews.inner().request_pending(page, 1, "One".to_owned());
        let second = previews.inner().request_pending(page, 1, "One".to_owned());
        assert_eq!(previews.pending().len(), 1);
        assert!(previews.complete(page, 1, Bytes::from_static(PNG)));
        let key = (page, 1);
        assert_eq!(
            previews.wait_for(key, first, PREVIEW_TIMEOUT).await,
            Some(Bytes::from_static(PNG))
        );
        assert_eq!(
            previews.wait_for(key, second, PREVIEW_TIMEOUT).await,
            Some(Bytes::from_static(PNG))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_wait_abandons_only_its_pending_request() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let receiver = previews.inner().request_pending(page, 1, "One".to_owned());
        let result = previews
            .wait_for((page, 1), receiver, Duration::from_millis(10))
            .await;
        assert_eq!(result, None);
        assert!(previews.pending().is_empty());
        // A later call can request the same version again.
        let _receiver = previews.inner().request_pending(page, 1, "One".to_owned());
        assert_eq!(previews.pending().len(), 1);
    }

    #[test]
    fn a_newer_version_abandons_the_pending_older_version() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let older = previews.inner().request_pending(page, 1, "One".to_owned());
        let _newer = previews.inner().request_pending(page, 2, "One".to_owned());
        let pending = previews.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].version, 2);
        assert_eq!(ready(&older), None);
    }

    #[test]
    fn the_cache_is_bounded_by_entries_and_bytes() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let versions = MAX_CACHED_PREVIEWS as u32 + 8;
        for version in 0..versions {
            assert!(previews.complete(page, version, Bytes::from_static(PNG)));
        }
        assert_eq!(previews.cached(page, 0), None);
        assert_eq!(
            previews.cached(page, versions - 1),
            Some(Bytes::from_static(PNG))
        );

        let big = Bytes::from(vec![0u8; 1024 * 1024]);
        let large_versions = (MAX_CACHED_BYTES / big.len()) as u32 + 4;
        let large = Id::new();
        for version in 0..large_versions {
            assert!(previews.complete(large, version, big.clone()));
        }
        assert_eq!(previews.cached(large, 0), None);
        assert_eq!(previews.cached(large, large_versions - 1), Some(big));
    }

    #[test]
    fn an_oversized_preview_is_refused() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let _receiver = previews.inner().request_pending(page, 1, "One".to_owned());
        let bytes = Bytes::from(vec![0u8; MAX_PREVIEW_BYTES + 1]);
        assert!(!previews.complete(page, 1, bytes));
        assert_eq!(previews.cached(page, 1), None);
        assert_eq!(previews.pending().len(), 1);
    }

    fn ready(receiver: &watch::Receiver<PreviewState>) -> Option<Bytes> {
        match &*receiver.borrow() {
            PreviewState::Ready(bytes) => Some(bytes.clone()),
            PreviewState::Waiting | PreviewState::Abandoned => None,
        }
    }
}
