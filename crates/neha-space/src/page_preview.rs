//! Page previews: the Space brokers a rendered PNG of one Page to a client
//! that cannot open a Neha page, such as WeChat.
//!
//! The Space never renders HTML itself. When a caller needs a preview, this
//! module records a pending request; the Desktop shell's Local Space poller
//! fetches the Page's HTML with its own session cookie, renders it in a
//! hidden sandboxed Electron window, and POSTs the PNG back here. Results
//! then live twice: in memory, keyed by the Page, its current version, and the
//! requester, bounded in count and bytes; and in the blob store under that
//! requester and the version's content digest. A durable preview is never
//! shared between requesters.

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
use tokio::sync::{Notify, watch};

use crate::error::ApiError;
use crate::server::{Authed, SpaceServer};
use neha_blob::blobs::{Blobs, DerivedKind};

/// The largest PNG preview the Desktop shell may return.
pub(crate) const MAX_PREVIEW_BYTES: usize = 2 * 1024 * 1024;
/// The signature every uploaded preview must start with.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The most previews kept in memory.
const MAX_CACHED_PREVIEWS: usize = 32;
/// The total bytes all cached previews may occupy.
const MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;
/// How long a preview request waits for the Desktop shell.
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(6);

/// The rendered Page previews the Space has cached and requested.
#[derive(Default)]
pub(crate) struct PagePreviews {
    inner: Mutex<Inner>,
    queued: Notify,
}

impl PagePreviews {
    /// Creates an empty preview broker.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Returns the PNG preview of `page`'s current version, or `None` when no
    /// preview could be rendered in time.
    ///
    /// A cached preview returns immediately. Otherwise the request is made
    /// pending for the Desktop shell and this call waits up to six seconds for
    /// the POST that completes it. Both the pending request and its cached
    /// result in memory belong to `requester`, and only that signed-in
    /// account can list, complete, or read them, so a reader who cannot
    /// deliver the Page cannot poison another member's preview. The durable
    /// copy is keyed by the same requester and content, so it is read only for
    /// the requester who rendered it; a store error counts as a miss.
    pub(crate) async fn preview(
        &self,
        server: &crate::server::SpaceServer,
        page: neha::id::Id,
        requester: neha::id::Id,
    ) -> Option<bytes::Bytes> {
        let view = match server.store.reader().page_by_id(page).await {
            Ok(Some(view)) => view,
            Ok(None) | Err(_) => return None,
        };
        // Both cache layers belong to this requester, so only a member who may
        // read the Page gets a byte of its preview.
        {
            let state = server.state.read().ok()?;
            if !state.can_read_page(&view.access, view.owner, view.chat, requester) {
                return None;
            }
        }
        let key = (page, view.current_version, requester);
        if let Some(bytes) = self.inner().cache.get(&key).cloned() {
            return Some(bytes);
        }
        if let Some(bytes) = durable_preview(&server.blobs, requester, &view.sha256).await {
            self.inner().cache_insert(key, bytes.clone());
            return Some(bytes);
        }
        let receiver = self.request_pending(page, view.current_version, view.title, requester);
        self.wait_for(key, key, receiver, PREVIEW_TIMEOUT).await
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn request_pending(
        &self,
        page: Id,
        version: u32,
        title: String,
        requester: Id,
    ) -> watch::Receiver<PreviewState> {
        let (inserted, receiver) = {
            let mut inner = self.inner();
            inner.prune_expired();
            inner.pending.retain(|&(id, v, _), old| {
                if id == page && v != version {
                    old.state.send_replace(PreviewState::Abandoned);
                    return false;
                }
                true
            });
            let mut inserted = false;
            let receiver = inner
                .pending
                .entry((page, version, requester))
                .or_insert_with(|| {
                    inserted = true;
                    Pending::new(page, version, title, requester)
                })
                .state
                .subscribe();
            (inserted, receiver)
        };
        if inserted {
            self.queued.notify_waiters();
        }
        receiver
    }

    async fn wait_pending(&self, requester: Id, wait: Duration) -> Vec<PendingPage> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            // Subscribe before checking the queue. Other requesters may also
            // wake this poll, but cannot extend its deadline or expose a Page.
            let queued = self.queued.notified();
            tokio::pin!(queued);
            queued.as_mut().enable();
            let pages = self.pending_for(requester);
            if !pages.is_empty() || tokio::time::Instant::now() >= deadline {
                return pages;
            }
            if tokio::time::timeout_at(deadline, queued).await.is_err() {
                return Vec::new();
            }
        }
    }

    /// Waits for one pending request, abandoning it when the timeout passes.
    async fn wait_for(
        &self,
        pending_key: (Id, u32, Id),
        cache_key: (Id, u32, Id),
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
                if let Some(bytes) = inner.cache.get(&cache_key).cloned() {
                    return Some(bytes);
                }
                if let Some(pending) = inner.pending.remove(&pending_key) {
                    pending.state.send_replace(PreviewState::Abandoned);
                }
                None
            }
        }
    }

    /// Returns the pending requests, oldest Page first, pruning expired ones.
    fn pending_for(&self, requester: Id) -> Vec<PendingPage> {
        let mut inner = self.inner();
        inner.prune_expired();
        let mut pages: Vec<PendingPage> = inner
            .pending
            .values()
            .filter(|pending| pending.requester == requester)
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

    /// Completes one requester's pending preview and wakes its waiters.
    ///
    /// Returns `false` when the bytes exceed the preview limit or no pending
    /// request belongs to this requester for that Page version.
    fn complete_pending(&self, page: Id, version: u32, requester: Id, bytes: Bytes) -> bool {
        if bytes.len() > MAX_PREVIEW_BYTES {
            return false;
        }
        let mut inner = self.inner();
        let pending_key = (page, version, requester);
        let Some(pending) = inner.pending.remove(&pending_key) else {
            return false;
        };
        inner.cache_insert((page, version, requester), bytes.clone());
        pending.state.send_replace(PreviewState::Ready(bytes));
        true
    }

    #[cfg(test)]
    fn cached(&self, page: Id, version: u32, requester: Id) -> Option<Bytes> {
        self.inner().cache.get(&(page, version, requester)).cloned()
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

#[derive(Deserialize)]
pub(crate) struct PendingQuery {
    #[serde(default)]
    wait_ms: u64,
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
    requester: Id,
    title: String,
    content_url: String,
    deadline: Instant,
    state: watch::Sender<PreviewState>,
}

impl Pending {
    fn new(page: Id, version: u32, title: String, requester: Id) -> Self {
        let (state, _) = watch::channel(PreviewState::Waiting);
        Self {
            page,
            version,
            requester,
            title,
            content_url: format!("/api/pages/{page}/content?v={version}"),
            deadline: Instant::now() + PREVIEW_TIMEOUT,
            state,
        }
    }
}

#[derive(Default)]
struct Inner {
    pending: HashMap<(Id, u32, Id), Pending>,
    cache: HashMap<(Id, u32, Id), Bytes>,
    /// Cache insertion order, oldest first.
    order: VecDeque<(Id, u32, Id)>,
    cached_bytes: usize,
}

impl Inner {
    fn prune_expired(&mut self) {
        let now = Instant::now();
        let expired: Vec<(Id, u32, Id)> = self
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

    fn cache_insert(&mut self, key: (Id, u32, Id), bytes: Bytes) {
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
    Authed { account, session }: Authed,
    Query(query): Query<PendingQuery>,
) -> Result<Json<PendingPages>, ApiError> {
    let mut stopping = server.subscribe_stopping();
    if server.is_closed() {
        return Ok(Json(PendingPages { pages: Vec::new() }));
    }
    let wait = Duration::from_millis(query.wait_ms.min(30_000));
    let pending = tokio::select! {
        _ = stopping.recv() => Vec::new(),
        pages = server.page_previews.wait_pending(account.id, wait) => pages,
    };
    if pending.is_empty() {
        return Ok(Json(PendingPages { pages: pending }));
    }
    // A Session can be revoked while its poll is waiting for work.
    if !wait.is_zero()
        && !server
            .session_exists_with_source(account.id, &session)
            .await?
    {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "the token is not valid",
        ));
    }
    let ids: Vec<Id> = pending.iter().map(|page| page.page).collect();
    let projected: std::collections::HashMap<Id, neha::surface::PageView> = server
        .store
        .reader()
        .pages_by_ids(&ids, None)
        .await
        .map_err(|_| ApiError::internal("the Pages could not be read"))?
        .into_iter()
        .map(|page| (page.id, page))
        .collect();
    let state = server
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let pages = pending
        .into_iter()
        .filter(|page| {
            projected.get(&page.page).is_some_and(|view| {
                state.can_read_page(&view.access, view.owner, view.chat, account.id)
            })
        })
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
        if !state.can_read_page(&current.access, current.owner, current.chat, account.id) {
            return Err(ApiError::not_found("no such Page"));
        }
    }
    // A preview always belongs to the version it was requested for; an older
    // capture must never hide the newer version.
    if current.current_version != query.version {
        return Err(ApiError::conflict("the Page has a newer version"));
    }
    if !server
        .page_previews
        .complete_pending(page, query.version, account.id, bytes.clone())
    {
        return Err(ApiError::conflict(
            "no Page preview was requested for this Page",
        ));
    }
    cache_durably(&server.blobs, account.id, &current.sha256, bytes).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Returns the requester-scoped durable cache name of one Page version.
fn preview_cache_name(requester: Id, sha256: &str) -> String {
    format!("{requester}-{sha256}.png")
}

/// Reads one requester's Page version preview from the durable cache.
///
/// The requester is part of the key, so another member's upload can never
/// answer this read. An absent entry is a miss, and so is a store error: the
/// preview is rendered again rather than the delivery failing.
async fn durable_preview(blobs: &Blobs, requester: Id, sha256: &str) -> Option<Bytes> {
    match blobs
        .get_derived(
            DerivedKind::PagePreview,
            &preview_cache_name(requester, sha256),
        )
        .await
    {
        Ok(Some(bytes)) if !bytes.is_empty() => Some(Bytes::from(bytes)),
        Ok(_) => None,
        Err(error) => {
            tracing::debug!(
                target: "neha::page_preview",
                event = "page_preview.cache_read_failed",
                error_kind = error.kind(),
                "the durable Page preview could not be read"
            );
            None
        }
    }
}

/// Writes one Page version's preview to the durable cache, best effort.
///
/// The bytes are already validated and in memory for the requester; a store
/// that cannot keep them only costs the next requester a render, so the
/// upload still succeeds. Only the error kind is logged: a store's message
/// can quote a remote response body.
async fn cache_durably(blobs: &Blobs, requester: Id, sha256: &str, bytes: Bytes) {
    if let Err(error) = blobs
        .put_derived_if_absent(
            DerivedKind::PagePreview,
            &preview_cache_name(requester, sha256),
            bytes,
        )
        .await
    {
        tracing::debug!(
            target: "neha::page_preview",
            event = "page_preview.cache_write_failed",
            error_kind = error.kind(),
            "the Page preview could not be cached"
        );
    }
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
            if !bytes.starts_with(PNG_SIGNATURE) {
                return Err(ApiError::invalid_argument("a Page preview must be a PNG"));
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

    #[tokio::test(start_paused = true)]
    async fn a_zero_wait_poll_returns_immediately_for_empty_and_ready_queues() {
        let previews = PagePreviews::new();
        let requester = Id::new();
        let page = Id::new();

        assert!(
            tokio::time::timeout(
                Duration::ZERO,
                previews.wait_pending(requester, Duration::ZERO)
            )
            .await
            .expect("empty zero-wait poll returns immediately")
            .is_empty()
        );

        let _own = previews.request_pending(page, 1, "Report".to_owned(), requester);
        let pages = tokio::time::timeout(
            Duration::ZERO,
            previews.wait_pending(requester, Duration::ZERO),
        )
        .await
        .expect("ready zero-wait poll returns immediately");
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].page, page);
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_poll_only_answers_work_for_its_requester() {
        let previews = PagePreviews::new();
        let requester = Id::new();
        let page = Id::new();
        let wait = Duration::from_secs(25);
        let poll = previews.wait_pending(requester, wait);
        tokio::pin!(poll);
        assert!(futures_util::poll!(poll.as_mut()).is_pending());
        let _other = previews.request_pending(page, 1, "Report".to_owned(), Id::new());
        assert!(futures_util::poll!(poll.as_mut()).is_pending());
        let _own = previews.request_pending(page, 1, "Report".to_owned(), requester);
        let pages = tokio::time::timeout(Duration::ZERO, poll)
            .await
            .expect("the new request wakes the poll");
        assert_eq!(pages[0].page, page);
        assert!(previews.wait_pending(Id::new(), wait).await.is_empty());
    }

    #[test]
    fn a_completed_preview_is_cached_and_no_longer_pending() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let requester = Id::new();
        let receiver = previews.request_pending(page, 3, "Report".to_owned(), requester);
        let pending = previews.pending_for(requester);
        assert_eq!(
            pending,
            vec![PendingPage {
                page,
                version: 3,
                title: "Report".to_owned(),
                content_url: format!("/api/pages/{page}/content?v=3"),
            }]
        );
        assert!(previews.complete_pending(page, 3, requester, Bytes::from_static(PNG)));
        assert!(previews.pending_for(requester).is_empty());
        assert_eq!(
            previews.cached(page, 3, requester),
            Some(Bytes::from_static(PNG))
        );
        assert_eq!(ready(&receiver), Some(Bytes::from_static(PNG)));
    }

    #[test]
    fn another_members_preview_never_reads_the_first_members_cache() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let first = Id::new();
        let second = Id::new();
        let _receiver = previews.request_pending(page, 1, "Report".to_owned(), first);
        assert!(previews.complete_pending(page, 1, first, Bytes::from_static(PNG)));
        assert_eq!(
            previews.cached(page, 1, first),
            Some(Bytes::from_static(PNG))
        );
        assert!(
            previews.cached(page, 1, second).is_none(),
            "member B never reads the preview member A uploaded for the same Page version"
        );
        // Member B requests the same version and renders a different image:
        // it waits for its own pending request and caches under its own key.
        let second_receiver = previews.request_pending(page, 1, "Report".to_owned(), second);
        assert_eq!(previews.pending_for(second).len(), 1);
        const OTHER: &[u8] = b"\x89PNG\r\n\x1a\nother";
        assert!(previews.complete_pending(page, 1, second, Bytes::from_static(OTHER)));
        assert_eq!(
            previews.cached(page, 1, first),
            Some(Bytes::from_static(PNG)),
            "member A's cached image is untouched by B's upload"
        );
        assert_eq!(
            previews.cached(page, 1, second),
            Some(Bytes::from_static(OTHER)),
            "member B keeps its own rendered image"
        );
        assert_eq!(ready(&second_receiver), Some(Bytes::from_static(OTHER)));
    }

    #[test]
    fn only_the_requester_can_list_or_complete_a_pending_preview() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let requester = Id::new();
        let other = Id::new();
        let _receiver = previews.request_pending(page, 1, "One".to_owned(), requester);
        assert!(previews.pending_for(other).is_empty());
        assert!(
            !previews.complete_pending(page, 1, other, Bytes::from_static(PNG)),
            "another account cannot fulfill someone else's pending preview"
        );
        assert_eq!(previews.pending_for(requester).len(), 1);
        assert!(previews.cached(page, 1, requester).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn every_waiter_for_one_version_receives_the_completed_preview() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let requester = Id::new();
        let first = previews.request_pending(page, 1, "One".to_owned(), requester);
        let second = previews.request_pending(page, 1, "One".to_owned(), requester);
        assert_eq!(previews.pending_for(requester).len(), 1);
        assert!(previews.complete_pending(page, 1, requester, Bytes::from_static(PNG)));
        let pending_key = (page, 1, requester);
        let cache_key = (page, 1, requester);
        assert_eq!(
            previews
                .wait_for(pending_key, cache_key, first, PREVIEW_TIMEOUT)
                .await,
            Some(Bytes::from_static(PNG))
        );
        assert_eq!(
            previews
                .wait_for(pending_key, cache_key, second, PREVIEW_TIMEOUT)
                .await,
            Some(Bytes::from_static(PNG))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_wait_abandons_only_its_pending_request() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let requester = Id::new();
        let receiver = previews.request_pending(page, 1, "One".to_owned(), requester);
        let result = previews
            .wait_for(
                (page, 1, requester),
                (page, 1, requester),
                receiver,
                Duration::from_millis(10),
            )
            .await;
        assert_eq!(result, None);
        assert!(previews.pending_for(requester).is_empty());
        // A later call can request the same version again.
        let _receiver = previews.request_pending(page, 1, "One".to_owned(), requester);
        assert_eq!(previews.pending_for(requester).len(), 1);
    }

    #[test]
    fn a_newer_version_abandons_the_pending_older_version() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let requester = Id::new();
        let older = previews.request_pending(page, 1, "One".to_owned(), requester);
        let _newer = previews.request_pending(page, 2, "One".to_owned(), requester);
        let pending = previews.pending_for(requester);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].version, 2);
        assert_eq!(ready(&older), None);
    }

    #[test]
    fn the_cache_is_bounded_by_entries_and_bytes() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let requester = Id::new();
        let versions = MAX_CACHED_PREVIEWS as u32 + 8;
        for version in 0..versions {
            let _receiver = previews.request_pending(page, version, "Report".to_owned(), requester);
            assert!(previews.complete_pending(page, version, requester, Bytes::from_static(PNG)));
        }
        assert_eq!(previews.cached(page, 0, requester), None);
        assert_eq!(
            previews.cached(page, versions - 1, requester),
            Some(Bytes::from_static(PNG))
        );

        let big = Bytes::from(vec![0u8; 1024 * 1024]);
        let large_versions = (MAX_CACHED_BYTES / big.len()) as u32 + 4;
        let large = Id::new();
        for version in 0..large_versions {
            let _receiver = previews.request_pending(large, version, "Large".to_owned(), requester);
            assert!(previews.complete_pending(large, version, requester, big.clone()));
        }
        assert_eq!(previews.cached(large, 0, requester), None);
        assert_eq!(
            previews.cached(large, large_versions - 1, requester),
            Some(big)
        );
    }

    #[test]
    fn an_oversized_preview_is_refused() {
        let previews = PagePreviews::new();
        let page = Id::new();
        let requester = Id::new();
        let _receiver = previews.request_pending(page, 1, "One".to_owned(), requester);
        let bytes = Bytes::from(vec![0u8; MAX_PREVIEW_BYTES + 1]);
        assert!(!previews.complete_pending(page, 1, requester, bytes));
        assert_eq!(previews.cached(page, 1, requester), None);
        assert_eq!(previews.pending_for(requester).len(), 1);
    }

    fn ready(receiver: &watch::Receiver<PreviewState>) -> Option<Bytes> {
        match &*receiver.borrow() {
            PreviewState::Ready(bytes) => Some(bytes.clone()),
            PreviewState::Waiting | PreviewState::Abandoned => None,
        }
    }

    /// Opens a local blob store on a fresh temporary directory.
    fn local_blobs() -> (tempfile::TempDir, Blobs) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("blobs");
        std::fs::create_dir_all(&root).unwrap();
        let blobs = Blobs::open(&root, &crate::config::Storage::Local).unwrap();
        (dir, blobs)
    }

    #[tokio::test]
    async fn a_preview_is_kept_under_its_requester_and_content() {
        let (_dir, blobs) = local_blobs();
        let requester = Id::new();
        let sha256 = neha::blob::digest(b"<html>report</html>");
        assert!(
            durable_preview(&blobs, requester, &sha256).await.is_none(),
            "nothing is cached before a render"
        );

        cache_durably(&blobs, requester, &sha256, Bytes::from_static(PNG)).await;

        assert_eq!(
            blobs
                .get_derived(
                    DerivedKind::PagePreview,
                    &preview_cache_name(requester, &sha256),
                )
                .await
                .unwrap(),
            Some(PNG.to_vec()),
            "the preview lives under the requester and content digest"
        );
        assert_eq!(
            durable_preview(&blobs, requester, &sha256).await,
            Some(Bytes::from_static(PNG))
        );
        assert!(
            durable_preview(
                &blobs,
                requester,
                &neha::blob::digest(b"<html>edited</html>"),
            )
            .await
            .is_none(),
            "another version's content has no preview yet"
        );
    }

    #[tokio::test]
    async fn durable_previews_never_cross_requesters_and_the_first_writer_wins() {
        let (_dir, blobs) = local_blobs();
        let first = Id::new();
        let second = Id::new();
        let sha256 = neha::blob::digest(b"<html>shared report</html>");

        cache_durably(&blobs, first, &sha256, Bytes::from_static(PNG)).await;
        assert_eq!(
            durable_preview(&blobs, second, &sha256).await,
            None,
            "member B never reads member A's durable upload"
        );
        assert_eq!(
            blobs
                .get_derived(DerivedKind::PagePreview, &format!("{sha256}.png"))
                .await
                .unwrap(),
            None,
            "the old shareable global key is never read or written"
        );

        cache_durably(
            &blobs,
            second,
            &sha256,
            Bytes::from_static(b"second preview"),
        )
        .await;
        assert_eq!(
            durable_preview(&blobs, second, &sha256).await,
            Some(Bytes::from_static(b"second preview")),
            "member B renders and keeps its own preview"
        );
        assert_eq!(
            durable_preview(&blobs, first, &sha256).await,
            Some(Bytes::from_static(PNG)),
            "member B's upload never replaces member A's cache"
        );

        cache_durably(&blobs, first, &sha256, Bytes::from_static(b"replacement")).await;
        assert_eq!(
            durable_preview(&blobs, first, &sha256).await,
            Some(Bytes::from_static(PNG)),
            "the first durable writer wins"
        );
    }

    #[tokio::test]
    async fn a_store_that_cannot_hold_the_preview_costs_only_a_render() {
        let (dir, blobs) = local_blobs();
        // A file where the derived directory belongs makes every write and
        // read of the cache fail the way a full disk would.
        std::fs::write(dir.path().join("blobs").join("derived"), b"not a directory").unwrap();
        let sha256 = neha::blob::digest(b"<html>report</html>");
        let requester = Id::new();

        cache_durably(&blobs, requester, &sha256, Bytes::from_static(PNG)).await;

        assert_eq!(
            durable_preview(&blobs, requester, &sha256).await,
            None,
            "a store error is a cache miss, never a failed upload"
        );
    }
}
