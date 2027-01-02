//! Shared ordered Record follower for outbound sinks.
//!
//! Web Push and external-channel delivery both need the same loop: subscribe
//! to the live Record broadcast first, catch up through the ordered store in
//! 256-event pages, and recover from a lagged broadcast or a pruned cursor.
//! Each sink persists its own consumption cursor in the Space's existing
//! `meta` key-value table, so a restart resumes from that cursor instead of
//! skipping unconsumed events.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::record::Event;
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_record_sql::store::{ProjectedStore, StoreError};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

/// How old an unconsumed Record event may be and still be replayed after a
/// restart.
///
/// A persisted cursor whose first unconsumed event is older than this window
/// is treated as stale historical backlog and jumps straight to the current
/// record tail, so a long outage can never replay old notifications in a
/// storm.
pub(crate) const RESTART_REPLAY_WINDOW: Duration = Duration::from_secs(120);

/// How long a stopping Space lets an outbound follower flush buffered work
/// before its task is aborted. Covers one `assist_llm` call (4 s) plus a send
/// attempt; `channel_outbound` asserts that relationship at compile time.
pub(crate) const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_secs(6);

/// One event batch's delivery mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FollowerMode {
    /// Live processing: every event reaches the sink's normal rules.
    Normal,
    /// Restart replay: only the sink's still-pending T1 waits and recent
    /// unsent terminal replies may notify.
    RestartReplay,
}

/// What the follower's broadcast receiver has ready for its sink.
pub(crate) enum FollowerInput {
    /// A contiguous ordered batch, at most 256 events.
    Batch(Vec<Arc<Event>>),
    /// A batch followed by a store catch-up because the broadcast lagged or
    /// had a gap.
    BatchThenCatchUp(Vec<Arc<Event>>),
    /// The broadcast lagged, arrived out of order, or the cursor is behind.
    CatchUp,
    /// The broadcast sender closed.
    Closed,
}

/// A sink that applies contiguous Record event batches.
pub(crate) trait RecordFollowerSink {
    /// Processes one batch. The follower advances and persists its cursor past
    /// the batch after this returns.
    fn process_batch<'a>(
        &'a mut self,
        events: Vec<Arc<Event>>,
        mode: FollowerMode,
    ) -> BoxFuture<'a, ()>;
}

/// The result of resolving a follower's persisted cursor.
pub(crate) struct FollowerStart {
    pub(crate) cursor: Seq,
    /// True when a cursor persisted by an earlier process was found.
    pub(crate) resumed: bool,
}

/// One sink's persisted cursor and live broadcast subscription.
pub(crate) struct RecordFollower {
    store: Arc<ProjectedStore>,
    receiver: broadcast::Receiver<Arc<Event>>,
    cursor: Seq,
    /// The pre-recovery record tail used when a stale backlog jumps forward.
    resume_tail: Seq,
    name: &'static str,
    log_event: &'static str,
}

impl RecordFollower {
    /// Resolves `name`'s persisted cursor, or initializes it to `fallback` on
    /// the first run. A persisted cursor ahead of the pre-recovery tail is
    /// clamped so no event can be skipped forever.
    pub(crate) async fn resolve_cursor(
        store: &ProjectedStore,
        name: &'static str,
        fallback: Seq,
    ) -> FollowerStart {
        match store.follower_cursor(name).await {
            Ok(Some(cursor)) => FollowerStart {
                cursor: cursor.min(fallback),
                resumed: true,
            },
            Ok(None) => {
                if let Err(error) = store.set_follower_cursor(name, fallback).await {
                    tracing::warn!(
                        target: "neha::follower",
                        event = "follower.cursor_init_failed",
                        follower = name,
                        %error,
                        "could not persist initial follower cursor"
                    );
                }
                FollowerStart {
                    cursor: fallback,
                    resumed: false,
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::follower",
                    event = "follower.cursor_read_failed",
                    follower = name,
                    %error,
                    "could not read persisted follower cursor; starting from the startup cursor"
                );
                FollowerStart {
                    cursor: fallback,
                    resumed: false,
                }
            }
        }
    }

    /// Subscribes to the live Record broadcast and resumes from `start`.
    ///
    /// `resume_tail` is the record tail captured before startup recovery, so a
    /// stale backlog jump never skips events recovery appends afterwards.
    pub(crate) fn new(
        store: Arc<ProjectedStore>,
        events: &broadcast::Sender<Arc<Event>>,
        start: &FollowerStart,
        resume_tail: Seq,
        name: &'static str,
        log_event: &'static str,
    ) -> Self {
        Self {
            store,
            receiver: events.subscribe(),
            cursor: start.cursor,
            resume_tail: resume_tail.max(start.cursor),
            name,
            log_event,
        }
    }

    /// Returns the follower's current in-memory cursor.
    #[cfg(test)]
    pub(crate) fn cursor(&self) -> Seq {
        self.cursor
    }

    /// Persists the current cursor; failures are logged because the live
    /// follower continues from memory and retries on its next batch.
    pub(crate) async fn persist(&self) {
        if let Err(error) = self.store.set_follower_cursor(self.name, self.cursor).await {
            tracing::warn!(
                target: "neha::follower",
                event = "follower.cursor_persist_failed",
                follower = self.name,
                cursor = self.cursor.as_i64(),
                %error,
                "could not persist outbound follower cursor"
            );
        }
    }

    /// Waits for the next contiguous broadcast batch without touching a sink.
    pub(crate) async fn next(&mut self) -> FollowerInput {
        loop {
            match self.receiver.recv().await {
                Ok(event) => {
                    if event.seq <= self.cursor {
                        continue;
                    }
                    // Publishers append and then broadcast independently, so a
                    // later sequence may arrive first. Drain the ordered record
                    // instead of advancing the cursor over the missing event.
                    if self.cursor.next() != Some(event.seq) {
                        return FollowerInput::CatchUp;
                    }
                    let mut batch = vec![event];
                    let mut recover = false;
                    while batch.len() < 256 {
                        match self.receiver.try_recv() {
                            Ok(next) if next.seq <= self.cursor => {}
                            Ok(next) => {
                                if batch.last().and_then(|last| last.seq.next()) == Some(next.seq) {
                                    batch.push(next);
                                } else {
                                    // This buffered event stays in the record;
                                    // catch-up reads it after the contiguous batch.
                                    recover = true;
                                    break;
                                }
                            }
                            Err(TryRecvError::Lagged(_)) => {
                                recover = true;
                                break;
                            }
                            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                        }
                    }
                    return if recover {
                        FollowerInput::BatchThenCatchUp(batch)
                    } else {
                        FollowerInput::Batch(batch)
                    };
                }
                Err(RecvError::Lagged(_)) => return FollowerInput::CatchUp,
                Err(RecvError::Closed) => return FollowerInput::Closed,
            }
        }
    }

    /// Applies one received batch and persists the advanced cursor.
    pub(crate) async fn process_batch<S: RecordFollowerSink>(
        &mut self,
        sink: &mut S,
        events: Vec<Arc<Event>>,
        mode: FollowerMode,
    ) {
        let Some(last) = events.last().map(|event| event.seq) else {
            return;
        };
        if last <= self.cursor {
            return;
        }
        sink.process_batch(events, mode).await;
        self.cursor = last;
        self.persist().await;
    }

    /// Reads the ordered Record from the current cursor through the sink,
    /// advancing to the pruned floor when the cursor expired.
    pub(crate) async fn catch_up<S: RecordFollowerSink>(
        &mut self,
        sink: &mut S,
        mode: FollowerMode,
    ) {
        let reader = self.store.reader();
        loop {
            let before = self.cursor;
            let page = match reader.events_from(before, 256).await {
                Ok(page) => page,
                Err(StoreError::CursorExpired { floor_seq, .. }) => {
                    if floor_seq <= before {
                        return;
                    }
                    tracing::warn!(
                        target: "neha::follower",
                        event = self.log_event,
                        cursor = before.as_i64(),
                        floor_seq = floor_seq.as_i64(),
                        "outbound follower cursor fell behind pruned events floor; advancing to floor_seq"
                    );
                    self.cursor = floor_seq;
                    self.persist().await;
                    continue;
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::follower",
                        event = self.log_event,
                        cursor = before.as_i64(),
                        %error,
                        "outbound follower catch-up read failed"
                    );
                    return;
                }
            };
            if !page.events.is_empty() {
                self.process_batch(sink, page.events.into_iter().map(Arc::new).collect(), mode)
                    .await;
            }
            if page.next <= before {
                return;
            }
            if page.next > self.cursor {
                self.cursor = page.next;
                self.persist().await;
            }
        }
    }

    /// Replays a restarted follower's unconsumed events within
    /// [`RESTART_REPLAY_WINDOW`], skipping a stale backlog to the pre-recovery
    /// tail without reading it.
    ///
    /// Events recorded after the pre-recovery tail (for example Run recovery)
    /// happened in this process, so they run through the normal sink rules.
    ///
    /// The stale-backlog probe reads only the first unconsumed event, so a
    /// follower that fell more than [`RESTART_REPLAY_WINDOW`] behind skips the
    /// whole pre-recovery backlog up to `resume_tail` without scanning it,
    /// including any later events inside the window. This O(1) tradeoff bounds
    /// restart work for a huge backlog; events after `resume_tail` are never
    /// skipped.
    pub(crate) async fn catch_up_on_restart<S: RecordFollowerSink>(
        &mut self,
        sink: &mut S,
        now: Timestamp,
    ) {
        let window_us = i64::try_from(RESTART_REPLAY_WINDOW.as_micros()).unwrap_or(i64::MAX);
        let cutoff_us = now.as_microseconds().saturating_sub(window_us);
        if self.cursor >= self.resume_tail {
            self.catch_up(sink, FollowerMode::Normal).await;
            return;
        }
        loop {
            if self.cursor >= self.resume_tail {
                self.catch_up(sink, FollowerMode::Normal).await;
                return;
            }
            let before = self.cursor;
            let page = match self.store.reader().events_from(before, 1).await {
                Ok(page) => page,
                Err(StoreError::CursorExpired { floor_seq, .. }) => {
                    if floor_seq <= before {
                        return;
                    }
                    tracing::warn!(
                        target: "neha::follower",
                        event = self.log_event,
                        cursor = before.as_i64(),
                        floor_seq = floor_seq.as_i64(),
                        "outbound follower cursor fell behind pruned events floor; advancing to floor_seq"
                    );
                    self.cursor = floor_seq;
                    self.persist().await;
                    continue;
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::follower",
                        event = self.log_event,
                        cursor = before.as_i64(),
                        %error,
                        "outbound follower restart probe read failed"
                    );
                    return;
                }
            };
            if let Some(first) = page.events.first() {
                if first.seq > self.resume_tail {
                    // The first unconsumed event is already past the
                    // pre-recovery tail, so it belongs to this process.
                    self.catch_up(sink, FollowerMode::Normal).await;
                    return;
                }
                if first.at.as_microseconds() < cutoff_us {
                    if self.resume_tail > self.cursor {
                        self.cursor = self.resume_tail;
                        self.persist().await;
                    }
                    // Recovery events appended after the pre-recovery tail are
                    // new work for this process, not stale backlog.
                    self.catch_up(sink, FollowerMode::Normal).await;
                    return;
                }
                break;
            }
            if page.next <= before {
                return;
            }
            if page.next > self.cursor {
                self.cursor = page.next;
                self.persist().await;
            }
        }
        let reader = self.store.reader();
        loop {
            let before = self.cursor;
            let page = match reader.events_from(before, 256).await {
                Ok(page) => page,
                Err(StoreError::CursorExpired { floor_seq, .. }) => {
                    if floor_seq <= before {
                        return;
                    }
                    tracing::warn!(
                        target: "neha::follower",
                        event = self.log_event,
                        cursor = before.as_i64(),
                        floor_seq = floor_seq.as_i64(),
                        "outbound follower cursor fell behind pruned events floor; advancing to floor_seq"
                    );
                    self.cursor = floor_seq;
                    self.persist().await;
                    if self.cursor >= self.resume_tail {
                        self.catch_up(sink, FollowerMode::Normal).await;
                        return;
                    }
                    continue;
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::follower",
                        event = self.log_event,
                        cursor = before.as_i64(),
                        %error,
                        "outbound follower restart replay read failed"
                    );
                    return;
                }
            };
            let mut replay = Vec::new();
            let mut normal = Vec::new();
            for event in page.events {
                if event.seq <= self.resume_tail {
                    if event.at.as_microseconds() >= cutoff_us {
                        replay.push(Arc::new(event));
                    }
                } else {
                    normal.push(Arc::new(event));
                }
            }
            if !replay.is_empty() {
                self.process_batch(sink, replay, FollowerMode::RestartReplay)
                    .await;
            }
            if !normal.is_empty() {
                self.process_batch(sink, normal, FollowerMode::Normal).await;
            }
            if page.next <= before {
                return;
            }
            if page.next > self.cursor {
                self.cursor = page.next;
                self.persist().await;
            }
            if page.next > self.resume_tail {
                // Everything past the pre-recovery tail is new work for this
                // process and follows the normal sink rules.
                self.catch_up(sink, FollowerMode::Normal).await;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use neha::clock::Clock as _;
    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind};
    use neha::time::Timestamp;
    use neha_record_sql::store::{AppendRequest, ProjectedStore, Store as DatabaseStore};
    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct RecordingSink {
        seen: Vec<(Seq, FollowerMode)>,
    }

    impl RecordFollowerSink for RecordingSink {
        fn process_batch<'a>(
            &'a mut self,
            events: Vec<Arc<Event>>,
            mode: FollowerMode,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                for event in events {
                    self.seen.push((event.seq, mode));
                }
            })
        }
    }

    async fn projected(
        home: &crate::home::Home,
        clock: Arc<dyn neha::clock::Clock>,
    ) -> Arc<ProjectedStore> {
        let store = Arc::new(DatabaseStore::open_fast_for_test(home).await.unwrap());
        ProjectedStore::open_with_clock(store.backend(), clock)
            .await
            .unwrap()
    }

    fn joined(name: &str) -> EventDraft {
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(Id::new()),
            json!({"display_name": name, "is_admin": false}),
        )
    }

    async fn append(store: &ProjectedStore, fingerprint: &str, drafts: Vec<EventDraft>) -> Seq {
        store
            .append(AppendRequest::new(Id::new(), fingerprint, drafts))
            .await
            .unwrap()
            .last_seq
    }

    #[tokio::test]
    async fn a_restarted_follower_resumes_from_its_persisted_cursor() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha::clock::ManualClock::default());
        let store = projected(&home, clock.clone()).await;
        let (events, _) = broadcast::channel(64);
        let first = append(&store, "seed", vec![joined("Ada")]).await;
        let second = append(&store, "seed-2", vec![joined("Grace")]).await;

        let start = RecordFollower::resolve_cursor(&store, "test", Seq::ZERO).await;
        assert!(!start.resumed);
        let mut follower = RecordFollower::new(
            Arc::clone(&store),
            &events,
            &start,
            second,
            "test",
            "test.cursor_expired",
        );
        let mut sink = RecordingSink::default();
        follower.catch_up(&mut sink, FollowerMode::Normal).await;
        assert_eq!(
            sink.seen.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            vec![first, second]
        );
        assert_eq!(store.follower_cursor("test").await.unwrap(), Some(second));

        let third = append(&store, "seed-3", vec![joined("Linus")]).await;
        let restarted = RecordFollower::resolve_cursor(&store, "test", third).await;
        assert!(restarted.resumed);
        assert_eq!(restarted.cursor, second);
        let mut follower = RecordFollower::new(
            Arc::clone(&store),
            &events,
            &restarted,
            third,
            "test",
            "test.cursor_expired",
        );
        let mut sink = RecordingSink::default();
        follower.catch_up_on_restart(&mut sink, clock.now()).await;
        assert_eq!(
            sink.seen,
            vec![(third, FollowerMode::RestartReplay)],
            "the restarted follower resumes after the persisted cursor, not the startup tail"
        );
        assert_eq!(store.follower_cursor("test").await.unwrap(), Some(third));
    }

    #[tokio::test]
    async fn a_stale_restart_backlog_jumps_to_the_tail_without_replaying() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha::clock::ManualClock::default());
        let store = projected(&home, clock.clone()).await;
        let (events, _) = broadcast::channel(64);
        let now = clock.now();
        let old_at =
            Timestamp::from_microseconds(now.as_microseconds() - 3 * 60 * 1_000_000).unwrap();
        let old = store
            .append(AppendRequest::new(Id::new(), "old", vec![joined("Old")]).with_at(old_at))
            .await
            .unwrap()
            .last_seq;
        let start = RecordFollower::resolve_cursor(&store, "test", Seq::ZERO).await;
        assert!(!start.resumed);
        let mut follower = RecordFollower::new(
            Arc::clone(&store),
            &events,
            &start,
            old,
            "test",
            "test.cursor_expired",
        );
        let mut sink = RecordingSink::default();
        follower.catch_up_on_restart(&mut sink, now).await;
        assert!(
            sink.seen.is_empty(),
            "stale backlog must not reach the sink"
        );
        assert_eq!(store.follower_cursor("test").await.unwrap(), Some(old));
    }

    #[tokio::test]
    async fn a_clean_restart_delivers_events_after_the_resume_tail_as_normal() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha::clock::ManualClock::default());
        let store = projected(&home, clock.clone()).await;
        let (events, _) = broadcast::channel(64);
        let baseline = append(&store, "seed", vec![joined("Ada")]).await;
        let start = FollowerStart {
            cursor: baseline,
            resumed: true,
        };
        let mut follower = RecordFollower::new(
            Arc::clone(&store),
            &events,
            &start,
            baseline,
            "test",
            "test.cursor_expired",
        );
        let recovery = store
            .append(
                AppendRequest::new(Id::new(), "recovery", vec![joined("Recovery")])
                    .with_at(clock.now()),
            )
            .await
            .unwrap()
            .last_seq;
        let mut sink = RecordingSink::default();
        follower.catch_up_on_restart(&mut sink, clock.now()).await;
        assert_eq!(
            sink.seen,
            vec![(recovery, FollowerMode::Normal)],
            "events after the pre-recovery tail belong to this process"
        );
        assert_eq!(follower.cursor(), recovery);
    }

    #[tokio::test]
    async fn restart_replay_splits_at_the_resume_tail() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha::clock::ManualClock::default());
        let store = projected(&home, clock.clone()).await;
        let (events, _) = broadcast::channel(64);
        let baseline = append(&store, "seed", vec![joined("Ada")]).await;
        let recent = store
            .append(
                AppendRequest::new(Id::new(), "recent", vec![joined("Recent")])
                    .with_at(clock.now()),
            )
            .await
            .unwrap()
            .last_seq;
        let start = FollowerStart {
            cursor: baseline,
            resumed: true,
        };
        let mut follower = RecordFollower::new(
            Arc::clone(&store),
            &events,
            &start,
            recent,
            "test",
            "test.cursor_expired",
        );
        let recovery = store
            .append(
                AppendRequest::new(Id::new(), "recovery", vec![joined("Recovery")])
                    .with_at(clock.now()),
            )
            .await
            .unwrap()
            .last_seq;
        let mut sink = RecordingSink::default();
        follower.catch_up_on_restart(&mut sink, clock.now()).await;
        assert_eq!(
            sink.seen,
            vec![
                (recent, FollowerMode::RestartReplay),
                (recovery, FollowerMode::Normal)
            ],
            "the pre-recovery backlog replays and the recovery event runs normally"
        );
        assert_eq!(follower.cursor(), recovery);
    }

    #[tokio::test]
    async fn next_reports_a_sequence_gap_and_a_lagged_broadcast() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha::clock::ManualClock::default());
        let store = projected(&home, clock).await;
        let first = append(&store, "seed", vec![joined("Ada")]).await;
        let second = append(&store, "seed-2", vec![joined("Grace")]).await;
        let third = append(&store, "seed-3", vec![joined("Linus")]).await;
        let recorded = store
            .reader()
            .events_from(Seq::ZERO, 10)
            .await
            .unwrap()
            .events;
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[0].seq, first);
        assert_eq!(recorded[1].seq, second);
        assert_eq!(recorded[2].seq, third);

        let (sender, _) = broadcast::channel(8);
        let start = FollowerStart {
            cursor: first,
            resumed: true,
        };
        let mut follower = RecordFollower::new(
            Arc::clone(&store),
            &sender,
            &start,
            third,
            "test",
            "test.cursor_expired",
        );
        sender.send(Arc::new(recorded[2].clone())).unwrap();
        assert!(
            matches!(follower.next().await, FollowerInput::CatchUp),
            "an out-of-order event asks for a store catch-up"
        );

        let (sender, _) = broadcast::channel(1);
        let mut follower = RecordFollower::new(
            Arc::clone(&store),
            &sender,
            &start,
            third,
            "test",
            "test.cursor_expired",
        );
        sender.send(Arc::new(recorded[1].clone())).unwrap();
        sender.send(Arc::new(recorded[2].clone())).unwrap();
        assert!(
            matches!(follower.next().await, FollowerInput::CatchUp),
            "a lagged broadcast asks for a store catch-up"
        );
    }

    #[tokio::test]
    async fn resolve_cursor_clamps_a_persisted_cursor_above_the_startup_tail() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha::clock::ManualClock::default());
        let store = projected(&home, clock).await;
        let fallback = append(&store, "seed", vec![joined("Ada")]).await;
        let ahead = Seq::from_i64(fallback.as_i64() + 5).unwrap();
        store.set_follower_cursor("test", ahead).await.unwrap();
        let start = RecordFollower::resolve_cursor(&store, "test", fallback).await;
        assert!(start.resumed);
        assert_eq!(
            start.cursor, fallback,
            "a cursor ahead of the startup tail is clamped so no event is skipped"
        );
    }

    #[tokio::test]
    async fn catch_up_advances_to_the_pruned_floor_and_delivers_the_tail() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let clock = Arc::new(neha::clock::ManualClock::default());
        let store = projected(&home, clock.clone()).await;
        let now = clock.now();
        let old_at =
            Timestamp::from_microseconds(now.as_microseconds() - 10 * 86_400 * 1_000_000).unwrap();
        let old = store
            .append(AppendRequest::new(Id::new(), "old", vec![joined("Old")]).with_at(old_at))
            .await
            .unwrap()
            .last_seq;
        let later_at =
            Timestamp::from_microseconds(now.as_microseconds() + 20 * 86_400 * 1_000_000).unwrap();
        let tail = store
            .append(AppendRequest::new(Id::new(), "tail", vec![joined("Tail")]).with_at(later_at))
            .await
            .unwrap()
            .last_seq;
        let report = store.prune_events(7, 1, later_at).await.unwrap();
        assert!(report.floor_seq >= old, "{report:?}");
        assert!(report.floor_seq < tail, "{report:?}");
        let (events, _) = broadcast::channel(64);
        let start = FollowerStart {
            cursor: Seq::ZERO,
            resumed: false,
        };
        let mut follower = RecordFollower::new(
            Arc::clone(&store),
            &events,
            &start,
            tail,
            "test",
            "test.cursor_expired",
        );
        let mut sink = RecordingSink::default();
        follower.catch_up(&mut sink, FollowerMode::Normal).await;
        assert_eq!(
            sink.seen,
            vec![(tail, FollowerMode::Normal)],
            "the pruned floor is skipped and the retained tail is delivered"
        );
        assert_eq!(follower.cursor(), tail);
    }
}
