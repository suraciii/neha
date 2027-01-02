//! Live desktop presence and per-session time zones.
//!
//! Neither is recorded: a lease exists only while its session reports activity,
//! and a restart forgets both. The lease clock is monotonic. Presence suppresses
//! only Web Push: it changes no conversation state, no Automation deadline,
//! and no decision about whether a run is attended. The Attention Digest
//! baseline is likewise process-local: a User's own watermark is persisted in
//! the record store beside the record, and only the startup cursor lives here.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::seq::Seq;
use neha_record::clock::Clock;

/// How long a presence report suppresses notifications.
pub const LEASE_TTL: Duration = Duration::from_secs(120);

/// The delivery rule a notification follows against an Active lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// A Bot result: any fresh lease covers it.
    Result,
    /// A waiting card: only a lease for its Conversation covers it.
    Waiting,
    /// A new address: only a lease for its Conversation covers it.
    Address,
}

impl NoticeKind {
    /// Returns whether a fresh lease covers this notification.
    #[must_use]
    pub fn suppresses_on(self, lease: Option<Id>, conversation: Id) -> bool {
        self.suppresses_on_target(lease, None, conversation, None)
    }

    /// Returns whether a fresh `(conversation, thread)` lease covers a
    /// notification targeting `(conversation, thread)`.
    ///
    /// A `Result` stays suppressed by any active desktop lease (avoiding phone
    /// buzz while the User is actively using Neha on desktop). A `Waiting` or
    /// `Address` notification inside a specific Thread is suppressed only when
    /// the desktop is actively viewing that exact Thread — viewing the Group
    /// main stream alone does not silence an unopened Thread's approval or
    /// mention.
    #[must_use]
    pub fn suppresses_on_target(
        self,
        lease_conversation: Option<Id>,
        lease_thread: Option<Id>,
        conversation: Id,
        thread: Option<Id>,
    ) -> bool {
        match self {
            Self::Result => true,
            Self::Waiting | Self::Address => {
                lease_conversation == Some(conversation)
                    && (thread.is_none() || lease_thread == thread)
            }
        }
    }
}

#[derive(Debug)]
struct Lease {
    seen: Instant,
    conversation: Option<Id>,
    thread: Option<Id>,
}

/// Cross-device sync payload emitted whenever a User advances or toggles read
/// state on one of their Conversations or Threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadStateChange {
    pub user: Id,
    pub source_connection: Id,
    pub conversation: Id,
    pub thread: Option<Id>,
    pub read_seq: Seq,
    pub manual_unread: bool,
}

/// Connection membership and session time zones share one critical section.
#[derive(Default)]
struct Sessions {
    connections: HashSet<(Id, Id, Id)>,
    time_zones: HashMap<(Id, Id), Option<String>>,
    /// The last valid IANA time zone any live or recent session of one User
    /// reported, kept after that session disconnects so background wakes can
    /// render the same history time notes as the User's own Run.
    latest_time_zones: HashMap<Id, String>,
}

/// The most Runs one process remembers as taken over in a Neha client.
const MAX_TAKEN_OVER_RUNS: usize = 4096;

/// Runs a User voluntarily took over in a Neha client, in process memory.
///
/// Nothing is recorded: a restart forgets the set, and the channel reply then
/// fails open rather than being lost forever. The bound keeps a Run that
/// never finishes from growing the set without limit; the oldest entry leaves
/// first, which can only make a reply reach the phone once more.
#[derive(Default)]
struct TakenOverRuns {
    order: VecDeque<Id>,
    members: HashSet<Id>,
}

/// The live session state used to decide whether a desktop already sees a notice.
pub struct Presence {
    clock: Arc<dyn Clock>,
    /// One lease per WebSocket connection, never per authenticated session.
    leases: Mutex<HashMap<(Id, Id), Lease>>,
    /// Membership and zone release are atomic with respect to a new hello.
    sessions: Mutex<Sessions>,
    /// The record cursor this Space process started from. A Task that last
    /// changed at or before it predates this process, so it is not an unread
    /// outcome when the User has no watermark yet. It is never recorded.
    digest_baseline: Mutex<Option<Seq>>,
    /// Runs a User took over in a Neha client, so the phone is not buzzed
    /// with a result the User just handled. Process-local by design.
    taken_over: Mutex<TakenOverRuns>,
    /// Live cross-device read-state sync broadcast.
    read_state_changes: tokio::sync::broadcast::Sender<ReadStateChange>,
    /// Pauses a disconnect after membership removal for an interleaving test.
    #[cfg(any(test, feature = "test-support"))]
    disconnect_pause: Mutex<Option<Arc<std::sync::Barrier>>>,
}

impl Default for Presence {
    fn default() -> Self {
        Self {
            clock: Arc::new(crate::clock::SystemClock),
            leases: Mutex::new(HashMap::new()),
            sessions: Mutex::new(Sessions::default()),
            digest_baseline: Mutex::new(None),
            taken_over: Mutex::new(TakenOverRuns::default()),
            read_state_changes: tokio::sync::broadcast::Sender::new(512),
            #[cfg(any(test, feature = "test-support"))]
            disconnect_pause: Mutex::new(None),
        }
    }
}

impl Presence {
    /// Uses an explicit clock.
    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            ..Self::default()
        }
    }

    fn now(&self) -> Instant {
        self.clock.monotonic_now()
    }

    /// Pauses each disconnect at its session-membership critical section.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_disconnect_for_test(&self, pause: Arc<std::sync::Barrier>) {
        *self.disconnect_pause.lock().expect("presence test pause") = Some(pause);
    }

    /// Opens one connection and remembers its session's validated time zone.
    pub fn connect(&self, user: Id, session: Id, connection: Id, time_zone: Option<&str>) {
        let mut sessions = self.sessions.lock().expect("presence sessions");
        sessions.connections.insert((user, session, connection));
        // An omitted or invalid zone on one tab must not clear another tab's
        // valid value for the same authenticated session.
        if let Some(name) = time_zone.filter(|name| neha::time::time_zone(name).is_some()) {
            sessions
                .time_zones
                .insert((user, session), Some(name.to_owned()));
            sessions.latest_time_zones.insert(user, name.to_owned());
        }
    }

    /// Records or releases one connection's desktop lease.
    pub fn report(&self, user: Id, connection: Id, active: bool, conversation: Option<Id>) {
        self.report_thread(user, connection, active, conversation, None);
    }

    /// Records or releases one connection's desktop lease, optionally scoped
    /// to an open Thread inside `conversation`.
    pub fn report_thread(
        &self,
        user: Id,
        connection: Id,
        active: bool,
        conversation: Option<Id>,
        thread: Option<Id>,
    ) {
        let now = self.now();
        let mut leases = self.leases.lock().expect("presence leases");
        leases.retain(|_, lease| now.duration_since(lease.seen) <= LEASE_TTL);
        if active {
            leases.insert(
                (user, connection),
                Lease {
                    seen: now,
                    conversation,
                    thread: conversation.and(thread),
                },
            );
        } else {
            leases.remove(&(user, connection));
        }
    }

    /// Subscribes to cross-device read-state changes.
    pub fn read_state_changes(&self) -> tokio::sync::broadcast::Receiver<ReadStateChange> {
        self.read_state_changes.subscribe()
    }

    /// Notifies other active connections of the same User that read state changed.
    pub fn notify_read_state_changed(&self, change: ReadStateChange) {
        let _ = self.read_state_changes.send(change);
    }

    /// Releases only the disconnecting connection's lease.
    pub fn disconnect(&self, user: Id, session: Id, connection: Id) {
        self.leases
            .lock()
            .expect("presence leases")
            .remove(&(user, connection));
        let mut sessions = self.sessions.lock().expect("presence sessions");
        sessions.connections.remove(&(user, session, connection));
        #[cfg(any(test, feature = "test-support"))]
        if let Some(pause) = self
            .disconnect_pause
            .lock()
            .expect("presence test pause")
            .clone()
        {
            pause.wait();
        }
        if !sessions
            .connections
            .iter()
            .any(|(account, authenticated, _)| *account == user && *authenticated == session)
        {
            sessions.time_zones.remove(&(user, session));
        }
    }

    /// Returns whether an active desktop already covers this notification.
    #[must_use]
    pub fn suppresses(&self, user: Id, kind: NoticeKind, conversation: Id) -> bool {
        self.suppresses_thread(user, kind, conversation, None)
    }

    /// Returns whether an active desktop already covers a notification for
    /// `(conversation, thread)`.
    #[must_use]
    pub fn suppresses_thread(
        &self,
        user: Id,
        kind: NoticeKind,
        conversation: Id,
        thread: Option<Id>,
    ) -> bool {
        let now = self.now();
        let leases = self.leases.lock().expect("presence leases");
        leases.iter().any(|((account, _), lease)| {
            *account == user
                && now.duration_since(lease.seen) <= LEASE_TTL
                && kind.suppresses_on_target(lease.conversation, lease.thread, conversation, thread)
        })
    }

    /// Returns whether a fresh lease of `user` is actively viewing
    /// `conversation`.
    ///
    /// Unlike [`Self::suppresses`] with [`NoticeKind::Result`], a lease that
    /// names no Conversation or another Conversation does not match: a Board
    /// Task result is suppressed only while its Board is the one on screen.
    #[must_use]
    pub fn viewing(&self, user: Id, conversation: Id) -> bool {
        self.viewing_thread(user, conversation, None)
    }

    /// Returns whether a fresh lease of `user` is actively viewing
    /// `(conversation, thread)`.
    ///
    /// Viewing a Group's main stream does not count as viewing one of its
    /// Threads, while a lease on a Thread does cover its Conversation's main
    /// stream.
    #[must_use]
    pub fn viewing_thread(&self, user: Id, conversation: Id, thread: Option<Id>) -> bool {
        let now = self.now();
        let leases = self.leases.lock().expect("presence leases");
        leases.iter().any(|((account, _), lease)| {
            *account == user
                && now.duration_since(lease.seen) <= LEASE_TTL
                && NoticeKind::Waiting.suppresses_on_target(
                    lease.conversation,
                    lease.thread,
                    conversation,
                    thread,
                )
        })
    }

    /// Returns whether `user` holds any fresh lease, with or without a
    /// Conversation.
    ///
    /// A desktop that lost focus reports `{ active: true, conversation: null }`
    /// while the User is still at the client, so the phone stays quiet but a
    /// waiting card still knows not to escalate at once.
    #[must_use]
    pub fn has_active_lease(&self, user: Id) -> bool {
        let now = self.now();
        let leases = self.leases.lock().expect("presence leases");
        leases.iter().any(|((account, _), lease)| {
            *account == user && now.duration_since(lease.seen) <= LEASE_TTL
        })
    }

    /// Remembers that a User took over `run` in a Neha client.
    pub fn mark_run_ui_interacted(&self, run: Id) {
        let mut taken = self.taken_over.lock().expect("presence taken over");
        if taken.members.insert(run) {
            taken.order.push_back(run);
            while taken.order.len() > MAX_TAKEN_OVER_RUNS {
                if let Some(oldest) = taken.order.pop_front() {
                    taken.members.remove(&oldest);
                }
            }
        }
    }

    /// Forgets a User's Neha-client takeover of `run`.
    ///
    /// Called when the User answers again from the external channel and when
    /// the Run reaches a terminal state, so neither the set nor a stale
    /// marker outlives its Run.
    pub fn clear_run_ui_interacted(&self, run: Id) {
        let mut taken = self.taken_over.lock().expect("presence taken over");
        if taken.members.remove(&run)
            && let Some(index) = taken.order.iter().position(|candidate| *candidate == run)
        {
            taken.order.remove(index);
        }
    }

    /// Returns whether a User took over `run` in a Neha client.
    #[must_use]
    pub fn is_run_ui_interacted(&self, run: Id) -> bool {
        self.taken_over
            .lock()
            .expect("presence taken over")
            .members
            .contains(&run)
    }

    /// Returns whether a channel-started Run's notice stays quiet because the
    /// User already took it over in Neha and is looking at its Conversation.
    ///
    /// Both facts are required: a takeover with the User elsewhere still
    /// reaches the channel, and merely viewing the Chat without having acted
    /// in Neha never suppresses the Run the channel started.
    #[must_use]
    pub fn suppresses_channel_run(&self, run: Id, user: Id, chat: Id) -> bool {
        self.suppresses_channel_run_thread(run, user, chat, None)
    }

    /// Returns whether a channel-started Run's notice stays quiet because the
    /// User already took it over in Neha and is looking at its
    /// `(conversation, thread)`.
    #[must_use]
    pub fn suppresses_channel_run_thread(
        &self,
        run: Id,
        user: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> bool {
        self.is_run_ui_interacted(run) && self.viewing_thread(user, chat, thread)
    }

    /// Returns how many fresh or stale connection leases a User currently holds.
    #[must_use]
    pub fn lease_count(&self, user: Id) -> usize {
        self.leases
            .lock()
            .expect("presence leases")
            .keys()
            .filter(|(account, _)| *account == user)
            .count()
    }

    /// Returns the record cursor this Space process started from, when one was
    /// anchored.
    #[must_use]
    pub fn digest_baseline(&self) -> Option<Seq> {
        *self
            .digest_baseline
            .lock()
            .expect("presence digest baseline")
    }

    /// Anchors the digest baseline at the record cursor the process started at.
    ///
    /// It only moves forward, so a later call cannot lower it. Returns the
    /// baseline now held.
    pub fn anchor_digest_baseline(&self, seq: Seq) -> Seq {
        let mut baseline = self
            .digest_baseline
            .lock()
            .expect("presence digest baseline");
        let next = baseline.map_or(seq, |current| current.max(seq));
        *baseline = Some(next);
        next
    }

    /// Returns the record cursor at or below which no Board Task outcome is
    /// unread for a User whose persisted watermark is `seen`.
    ///
    /// A User's own watermark wins after they mark a backlog seen. With no
    /// watermark, the process baseline keeps every outcome that already
    /// existed when the Space started from appearing as unread.
    #[must_use]
    pub fn digest_floor(&self, seen: Option<Seq>) -> Option<Seq> {
        match (seen, self.digest_baseline()) {
            (Some(seen), Some(baseline)) => Some(seen.max(baseline)),
            (seen, baseline) => seen.or(baseline),
        }
    }

    /// Returns a session's remembered IANA time zone.
    #[must_use]
    pub fn time_zone(&self, user: Id, session: Id) -> Option<String> {
        self.sessions
            .lock()
            .expect("presence sessions")
            .time_zones
            .get(&(user, session))
            .cloned()
            .flatten()
    }

    /// Returns the most recently reported IANA time zone of `user`, even
    /// after that session disconnected, for background wakes that have no
    /// live Run to inherit it from.
    #[must_use]
    pub fn latest_time_zone(&self, user: Id) -> Option<String> {
        self.sessions
            .lock()
            .expect("presence sessions")
            .latest_time_zones
            .get(&user)
            .cloned()
    }

    /// Drops every live lease and session entry when a Space closes.
    pub fn clear(&self) {
        self.leases.lock().expect("presence leases").clear();
        let mut taken = self.taken_over.lock().expect("presence taken over");
        taken.order.clear();
        taken.members.clear();
        drop(taken);
        let mut sessions = self.sessions.lock().expect("presence sessions");
        sessions.connections.clear();
        sessions.time_zones.clear();
        sessions.latest_time_zones.clear();
        // The digest baseline belongs to this process's start, not to a
        // connection or a User's watermark: keeping it means a close and the
        // next read cannot revive the history the baseline already covers.
    }
}

#[cfg(test)]
mod tests {
    use neha_record::clock::ManualClock;

    use super::*;

    #[test]
    fn a_lease_covers_completion_or_its_own_conversation_until_the_ttl() {
        let clock = Arc::new(ManualClock::default());
        let presence = Presence::with_clock(clock.clone());
        let user = Id::new();
        let session = Id::new();
        let connection = Id::new();
        let here = Id::new();
        let elsewhere = Id::new();
        presence.connect(user, session, connection, None);
        presence.report(user, connection, true, Some(here));
        assert!(presence.suppresses(user, NoticeKind::Result, elsewhere));
        assert!(presence.suppresses(user, NoticeKind::Waiting, here));
        assert!(presence.suppresses(user, NoticeKind::Address, here));
        assert!(!presence.suppresses(user, NoticeKind::Waiting, elsewhere));
        assert!(!presence.suppresses(user, NoticeKind::Address, elsewhere));
        clock.advance(LEASE_TTL);
        assert!(presence.suppresses(user, NoticeKind::Result, elsewhere));
        clock.advance(Duration::from_nanos(1));
        assert!(!presence.suppresses(user, NoticeKind::Result, elsewhere));
        presence.report(user, connection, false, None);
        assert!(!presence.suppresses(user, NoticeKind::Result, elsewhere));
    }

    #[test]
    fn viewing_matches_only_a_fresh_lease_on_that_conversation() {
        let clock = Arc::new(ManualClock::default());
        let presence = Presence::with_clock(clock.clone());
        let user = Id::new();
        let session = Id::new();
        let connection = Id::new();
        let board = Id::new();
        let elsewhere = Id::new();
        presence.connect(user, session, connection, None);
        presence.report(user, connection, true, Some(board));
        assert!(presence.viewing(user, board));
        assert!(!presence.viewing(user, elsewhere));
        assert!(!presence.viewing(Id::new(), board));
        clock.advance(LEASE_TTL);
        assert!(presence.viewing(user, board));
        clock.advance(Duration::from_nanos(1));
        assert!(!presence.viewing(user, board));
        // A lease that names no Conversation is not viewing any Board.
        presence.report(user, connection, true, None);
        assert!(!presence.viewing(user, board));
    }

    #[test]
    fn an_unfocused_lease_is_active_without_viewing_a_conversation() {
        let clock = Arc::new(ManualClock::default());
        let presence = Presence::with_clock(clock.clone());
        let user = Id::new();
        let session = Id::new();
        let connection = Id::new();
        let chat = Id::new();
        presence.connect(user, session, connection, None);
        presence.report(user, connection, true, None);
        assert!(presence.has_active_lease(user));
        assert!(!presence.viewing(user, chat));
        assert!(!presence.has_active_lease(Id::new()));
        clock.advance(LEASE_TTL);
        assert!(presence.has_active_lease(user));
        clock.advance(Duration::from_nanos(1));
        assert!(!presence.has_active_lease(user));
    }

    #[test]
    fn a_taken_over_run_clears_and_stays_bounded() {
        let presence = Presence::default();
        let first = Id::new();
        presence.mark_run_ui_interacted(first);
        assert!(presence.is_run_ui_interacted(first));
        presence.clear_run_ui_interacted(first);
        assert!(!presence.is_run_ui_interacted(first));
        presence.clear_run_ui_interacted(first);

        let oldest = Id::new();
        presence.mark_run_ui_interacted(oldest);
        for _ in 1..MAX_TAKEN_OVER_RUNS {
            presence.mark_run_ui_interacted(Id::new());
        }
        assert!(presence.is_run_ui_interacted(oldest));
        let newest = Id::new();
        presence.mark_run_ui_interacted(newest);
        assert!(!presence.is_run_ui_interacted(oldest));
        assert!(presence.is_run_ui_interacted(newest));
    }

    /// A channel notice goes quiet only when the User both acted on the Run in
    /// Neha and is looking at its Conversation; everything else reaches the
    /// channel.
    #[test]
    fn a_channel_run_stays_quiet_only_while_the_user_watches_it() {
        let clock = Arc::new(ManualClock::default());
        let presence = Presence::with_clock(clock.clone());
        let user = Id::new();
        let session = Id::new();
        let connection = Id::new();
        let chat = Id::new();
        let elsewhere = Id::new();
        let run = Id::new();
        let other_run = Id::new();
        presence.connect(user, session, connection, None);
        presence.report(user, connection, true, Some(chat));

        // Viewing the Conversation alone is not a takeover: the channel still
        // hears about the Run the channel started.
        assert!(!presence.suppresses_channel_run(run, user, chat));
        // A takeover with the User on another Conversation fails open.
        presence.mark_run_ui_interacted(run);
        assert!(presence.suppresses_channel_run(run, user, chat));
        assert!(!presence.suppresses_channel_run(run, user, elsewhere));
        // Another Run's takeover never silences this one.
        assert!(!presence.suppresses_channel_run(other_run, user, chat));
        // A blurred or closed client stops viewing at once.
        presence.report(user, connection, false, None);
        assert!(!presence.suppresses_channel_run(run, user, chat));
        presence.report(user, connection, true, Some(chat));
        assert!(presence.suppresses_channel_run(run, user, chat));
        // A stale lease has already stopped viewing.
        clock.advance(LEASE_TTL + Duration::from_nanos(1));
        assert!(!presence.suppresses_channel_run(run, user, chat));
    }

    #[test]
    fn disconnecting_one_connection_keeps_the_shared_sessions_other_lease() {
        let presence = Presence::default();
        let user = Id::new();
        let session = Id::new();
        let first = Id::new();
        let second = Id::new();
        let conversation = Id::new();
        presence.connect(user, session, first, Some("Asia/Taipei"));
        presence.connect(user, session, second, None);
        presence.report(user, first, true, Some(conversation));
        presence.report(user, second, true, Some(conversation));
        presence.disconnect(user, session, first);
        assert_eq!(presence.lease_count(user), 1);
        assert!(presence.suppresses(user, NoticeKind::Address, conversation));
        assert_eq!(
            presence.time_zone(user, session),
            Some("Asia/Taipei".to_owned())
        );
        presence.disconnect(user, session, second);
        assert_eq!(presence.lease_count(user), 0);
        assert!(!presence.suppresses(user, NoticeKind::Address, conversation));
        assert_eq!(presence.time_zone(user, session), None);
    }

    #[test]
    fn a_new_hello_interleaved_with_the_last_disconnect_keeps_its_time_zone() {
        let presence = std::sync::Arc::new(Presence::default());
        let user = Id::new();
        let session = Id::new();
        let old = Id::new();
        let new = Id::new();
        presence.connect(user, session, old, Some("Asia/Taipei"));
        let pause = std::sync::Arc::new(std::sync::Barrier::new(2));
        presence.pause_disconnect_for_test(pause.clone());
        let disconnecting = {
            let presence = presence.clone();
            std::thread::spawn(move || presence.disconnect(user, session, old))
        };
        pause.wait();
        let connecting = {
            let presence = presence.clone();
            std::thread::spawn(move || presence.connect(user, session, new, Some("Asia/Tokyo")))
        };
        disconnecting.join().unwrap();
        connecting.join().unwrap();
        assert_eq!(
            presence.time_zone(user, session),
            Some("Asia/Tokyo".to_owned())
        );
    }

    #[test]
    fn report_prunes_expired_leases_and_clear_drops_live_state() {
        let clock = Arc::new(ManualClock::default());
        let presence = Presence::with_clock(clock.clone());
        let user = Id::new();
        let session = Id::new();
        let stale = Id::new();
        let fresh = Id::new();
        presence.connect(user, session, stale, Some("UTC"));
        presence.report(user, stale, true, None);
        assert_eq!(presence.lease_count(user), 1);

        clock.advance(LEASE_TTL + Duration::from_secs(1));
        presence.connect(user, session, fresh, None);
        presence.report(user, fresh, true, None);
        assert_eq!(
            presence.lease_count(user),
            1,
            "expired leases are pruned when new reports arrive"
        );

        presence.clear();
        assert_eq!(presence.lease_count(user), 0);
        assert_eq!(presence.time_zone(user, session), None);
    }

    #[test]
    fn a_digest_baseline_only_moves_forward_and_survives_clear() {
        let presence = Presence::default();
        let seq = |value| Seq::from_i64(value).unwrap();
        assert_eq!(presence.digest_baseline(), None);
        assert_eq!(presence.digest_floor(None), None);

        assert_eq!(presence.anchor_digest_baseline(seq(20)), seq(20));
        assert_eq!(
            presence.anchor_digest_baseline(seq(10)),
            seq(20),
            "a later anchor cannot lower the baseline"
        );
        assert_eq!(presence.digest_floor(None), Some(seq(20)));

        // A User's watermark wins while it is newer than the baseline.
        assert_eq!(presence.digest_floor(Some(seq(30))), Some(seq(30)));
        assert_eq!(
            presence.digest_floor(Some(seq(10))),
            Some(seq(20)),
            "an older watermark never lowers the baseline"
        );

        // Clearing keeps this process's baseline.
        presence.clear();
        assert_eq!(presence.digest_baseline(), Some(seq(20)));
        assert_eq!(presence.digest_floor(None), Some(seq(20)));
    }

    #[test]
    fn thread_scoped_lease_suppresses_only_matching_thread() {
        let presence = Presence::default();
        let user = Id::new();
        let conn = Id::new();
        let group = Id::new();
        let thread_a = Id::new();
        let thread_b = Id::new();

        // Viewing the Group main stream suppresses main-stream mentions, not Thread mentions.
        presence.report_thread(user, conn, true, Some(group), None);
        assert!(presence.suppresses_thread(user, NoticeKind::Address, group, None));
        assert!(!presence.suppresses_thread(user, NoticeKind::Address, group, Some(thread_a)));

        // Viewing Thread A suppresses Thread A, not Thread B.
        presence.report_thread(user, conn, true, Some(group), Some(thread_a));
        assert!(presence.suppresses_thread(user, NoticeKind::Address, group, Some(thread_a)));
        assert!(!presence.suppresses_thread(user, NoticeKind::Address, group, Some(thread_b)));

        // Waiting cards follow the same Thread scope: a lease on a Thread
        // covers its Conversation's main stream too, while a lease on the
        // main stream does not cover any Thread.
        assert!(presence.viewing_thread(user, group, Some(thread_a)));
        assert!(!presence.viewing_thread(user, group, Some(thread_b)));
        presence.report_thread(user, conn, true, Some(group), None);
        assert!(!presence.viewing_thread(user, group, Some(thread_a)));
        assert!(!presence.suppresses_thread(user, NoticeKind::Waiting, group, Some(thread_a)));
        assert!(presence.suppresses_thread(user, NoticeKind::Waiting, group, None));

        // A channel-started Run's takeover follows the same Thread scope.
        let run = Id::new();
        presence.mark_run_ui_interacted(run);
        assert!(!presence.suppresses_channel_run_thread(run, user, group, Some(thread_a)));
        presence.report_thread(user, conn, true, Some(group), Some(thread_a));
        assert!(presence.suppresses_channel_run_thread(run, user, group, Some(thread_a)));
    }
}
