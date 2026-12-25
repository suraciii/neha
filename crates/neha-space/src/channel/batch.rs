//! Deterministic batching state machines for channel delivery.
//!
//! Two pure buffers decide when a delivery waits:
//!
//! - A blocking Approval or Question card waits in a fixed four-second window
//!   per connection so several cards that arrive together become one WeChat
//!   message. A lone card still leaves at the end of that window.
//! - A Board Task terminal transition waits in a sliding 60/90-second window
//!   per connection so one task result is written once after a short quiet
//!   period, and a burst of task results becomes one message.
//!
//! Neither type reads a clock or sleeps: callers pass `now` (Unix
//! microseconds), which keeps every boundary a deterministic unit test.

use std::collections::{BTreeMap, HashMap};

use neha::id::Id;

/// How long a connection collects blocking cards before sending them.
pub(crate) const WAITING_BATCH_WINDOW_US: i64 = 4 * 1_000_000;

/// How long a waiting card stays in the Neha client before a Smart-sync
/// channel escalates it to the phone.
///
/// While the User has any fresh Active lease elsewhere (another Conversation,
/// or a desktop that just lost focus) the card waits here first, so a glance
/// at the UI is enough to handle it without the phone buzzing.
pub(crate) const WAITING_ESCALATION_WINDOW_US: i64 = 60 * 1_000_000;

/// The blocking-card window for this process.
///
/// Production always uses [`WAITING_BATCH_WINDOW_US`]. A test process may
/// shorten it so channel integration tests do not wait four real seconds for
/// every Question or Approval card flush.
fn waiting_batch_window_us() -> i64 {
    #[cfg(any(test, feature = "test-support"))]
    {
        let micros = TEST_WAITING_BATCH_WINDOW_US.load(std::sync::atomic::Ordering::Relaxed);
        if micros > 0 {
            return micros;
        }
    }
    WAITING_BATCH_WINDOW_US
}

#[cfg(any(test, feature = "test-support"))]
static TEST_WAITING_BATCH_WINDOW_US: std::sync::atomic::AtomicI64 =
    std::sync::atomic::AtomicI64::new(0);

/// Shortens the waiting-card batch window for tests in this process;
/// `Duration::ZERO` restores [`WAITING_BATCH_WINDOW_US`].
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn set_waiting_batch_window_for_test(interval: std::time::Duration) {
    let micros = i64::try_from(interval.as_micros()).unwrap_or(i64::MAX);
    TEST_WAITING_BATCH_WINDOW_US.store(micros, std::sync::atomic::Ordering::Relaxed);
}
/// How long a Board Task result waits after the latest entry.
pub(crate) const TERMINAL_BATCH_QUIET_US: i64 = 60 * 1_000_000;
/// The longest a Board Task result may wait after the first entry.
pub(crate) const TERMINAL_BATCH_MAX_US: i64 = 90 * 1_000_000;
/// How long a delivered Task terminal state stays deduplicated.
pub(crate) const TERMINAL_SEEN_TTL_US: i64 = 300 * 1_000_000;

/// One connection's blocking-card window.
struct WaitingWindow<T> {
    opened_at: i64,
    entries: Vec<(Id, T)>,
}

/// Per-connection waiting windows for blocking Approval/Question cards.
///
/// The ordinary batch holds the four-second merge window; the outbound loop
/// keeps a second instance with [`WAITING_ESCALATION_WINDOW_US`] so escalated
/// cards never slow the ordinary flush.
pub(crate) struct WaitingBatch<T> {
    windows: BTreeMap<Id, WaitingWindow<T>>,
    window_us: i64,
}

impl<T> Default for WaitingBatch<T> {
    fn default() -> Self {
        Self::new(waiting_batch_window_us())
    }
}

impl<T> WaitingBatch<T> {
    /// Creates a batch whose windows close after `window_us` microseconds.
    pub(crate) fn new(window_us: i64) -> Self {
        Self {
            windows: BTreeMap::new(),
            window_us,
        }
    }

    /// Adds one card to a connection's current window, ignoring a repeat of
    /// the same card key inside that window.
    pub(crate) fn push(&mut self, connection: Id, key: Id, value: T, now: i64) {
        let window = self
            .windows
            .entry(connection)
            .or_insert_with(|| WaitingWindow {
                opened_at: now,
                entries: Vec::new(),
            });
        if !window.entries.iter().any(|(existing, _)| *existing == key) {
            window.entries.push((key, value));
        }
    }

    /// Removes and returns every window whose four seconds have elapsed.
    ///
    /// The caller flushes each returned connection once; a window with one card
    /// is still returned so a lone card leaves at the end of the window.
    pub(crate) fn due(&mut self, now: i64) -> Vec<(Id, Vec<T>)> {
        let window_us = self.window_us;
        let due: Vec<Id> = self
            .windows
            .iter()
            .filter(|(_, window)| now.saturating_sub(window.opened_at) >= window_us)
            .map(|(connection, _)| *connection)
            .collect();
        due.into_iter()
            .filter_map(|connection| {
                self.windows.remove(&connection).map(|window| {
                    (
                        connection,
                        window.entries.into_iter().map(|(_, value)| value).collect(),
                    )
                })
            })
            .collect()
    }

    /// Removes and returns every open window, ignoring its deadline.
    ///
    /// A stopping Space flushes its buffered cards instead of dropping them.
    pub(crate) fn drain_all(&mut self) -> Vec<(Id, Vec<T>)> {
        let connections: Vec<Id> = self.windows.keys().copied().collect();
        connections
            .into_iter()
            .filter_map(|connection| {
                self.windows.remove(&connection).map(|window| {
                    (
                        connection,
                        window.entries.into_iter().map(|(_, value)| value).collect(),
                    )
                })
            })
            .collect()
    }

    /// Drains every open window at shutdown: a window whose deadline has
    /// passed flushes whole, while a still-open window flushes only the
    /// entries `keep` names.
    ///
    /// The escalation batch uses this so a Space stopping never pushes a card
    /// the User is still looking at in Neha; the card stays pending in the
    /// record and the next process can still deliver it if the User leaves.
    pub(crate) fn drain_due_or(&mut self, now: i64, keep: impl Fn(&T) -> bool) -> Vec<(Id, Vec<T>)>
    where
        T: Clone,
    {
        let window_us = self.window_us;
        let mut drained = Vec::new();
        let connections: Vec<Id> = self.windows.keys().copied().collect();
        for connection in connections {
            let Some(window) = self.windows.get_mut(&connection) else {
                continue;
            };
            if now.saturating_sub(window.opened_at) >= window_us {
                let window = self.windows.remove(&connection).expect("window is present");
                drained.push((
                    connection,
                    window.entries.into_iter().map(|(_, value)| value).collect(),
                ));
                continue;
            }
            let selected: Vec<T> = window
                .entries
                .iter()
                .filter(|(_, value)| keep(value))
                .map(|(_, value)| value.clone())
                .collect();
            if selected.is_empty() {
                continue;
            }
            let keep_keys: Vec<Id> = window
                .entries
                .iter()
                .filter(|(_, value)| keep(value))
                .map(|(key, _)| *key)
                .collect();
            window.entries.retain(|(key, _)| !keep_keys.contains(key));
            if window.entries.is_empty() {
                self.windows.remove(&connection);
            }
            drained.push((connection, selected));
        }
        drained
    }

    /// Returns the number of open windows, for tests.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.windows.len()
    }
}

/// One connection's Board Task terminal window.
struct TerminalWindow<T> {
    opened_at: i64,
    last_at: i64,
    entries: Vec<T>,
}

impl<T> TerminalWindow<T> {
    fn deadline(&self) -> i64 {
        self.opened_at
            .saturating_add(TERMINAL_BATCH_MAX_US)
            .min(self.last_at.saturating_add(TERMINAL_BATCH_QUIET_US))
    }
}

/// Per-connection sliding windows for Board Task terminal results.
pub(crate) struct TerminalBatch<T> {
    windows: BTreeMap<Id, TerminalWindow<T>>,
    /// `(connection, transition)` pairs seen recently, so a redelivered
    /// terminal Event never becomes a second message. The transition is the
    /// Event's sequence: a Task that reopens and ends again is a new
    /// transition and is not mistaken for a duplicate.
    seen: HashMap<(Id, i64), i64>,
}

impl<T> Default for TerminalBatch<T> {
    fn default() -> Self {
        Self {
            windows: BTreeMap::new(),
            seen: HashMap::new(),
        }
    }
}

impl<T> TerminalBatch<T> {
    /// Adds one terminal result to a connection's window.
    ///
    /// Returns `false` when the same transition already appeared for that
    /// connection within the deduplication TTL. Callers flush due windows
    /// before pushing a new entry so an entry never extends a window that
    /// already expired.
    pub(crate) fn push(&mut self, connection: Id, transition: i64, value: T, now: i64) -> bool {
        self.seen
            .retain(|_, seen_at| now.saturating_sub(*seen_at) <= TERMINAL_SEEN_TTL_US);
        let key = (connection, transition);
        if self.seen.contains_key(&key) {
            return false;
        }
        self.seen.insert(key, now);
        let window = self
            .windows
            .entry(connection)
            .or_insert_with(|| TerminalWindow {
                opened_at: now,
                last_at: now,
                entries: Vec::new(),
            });
        window.last_at = now;
        window.entries.push(value);
        true
    }

    /// Removes and returns every window whose sliding deadline has passed.
    pub(crate) fn due(&mut self, now: i64) -> Vec<(Id, Vec<T>)> {
        self.seen
            .retain(|_, seen_at| now.saturating_sub(*seen_at) <= TERMINAL_SEEN_TTL_US);
        let due: Vec<Id> = self
            .windows
            .iter()
            .filter(|(_, window)| now >= window.deadline())
            .map(|(connection, _)| *connection)
            .collect();
        due.into_iter()
            .filter_map(|connection| {
                self.windows
                    .remove(&connection)
                    .map(|window| (connection, window.entries))
            })
            .collect()
    }

    /// Removes and returns every open window, ignoring its deadline.
    ///
    /// A stopping Space flushes its buffered results instead of dropping them.
    pub(crate) fn drain_all(&mut self) -> Vec<(Id, Vec<T>)> {
        let connections: Vec<Id> = self.windows.keys().copied().collect();
        connections
            .into_iter()
            .filter_map(|connection| {
                self.windows
                    .remove(&connection)
                    .map(|window| (connection, window.entries))
            })
            .collect()
    }
}

/// Returns the lowercase eight-hex-digit suffix derived from any identifier.
pub(crate) fn short_id_hex(id: Id) -> String {
    let text = id.to_string();
    let tail: String = text
        .chars()
        .filter(|character| character.is_ascii_hexdigit())
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    tail.to_ascii_lowercase()
}

fn parse_prefixed_hex_tag(token: &str, prefix: &str) -> Option<String> {
    let lower = token.to_ascii_lowercase();
    let hex = lower.strip_prefix(prefix)?;
    if hex.len() == 8 && hex.chars().all(|character| character.is_ascii_hexdigit()) {
        Some(hex.to_owned())
    } else {
        None
    }
}

/// Returns the lowercase eight-hex-digit suffix that addresses one Question.
pub(crate) fn question_tag_hex(question: Id) -> String {
    short_id_hex(question)
}

/// Returns the deterministic `#Q<8hex>` tag of one Question.
pub(crate) fn question_tag(question: Id) -> String {
    format!("#Q{}", question_tag_hex(question))
}

/// Parses a `#Q<8hex>` token, case-insensitively, into its lowercase hex tag.
///
/// The returned value has no `#Q` prefix so callers compare it with
/// [`question_tag_hex`] directly.
pub(crate) fn parse_question_tag_token(token: &str) -> Option<String> {
    parse_prefixed_hex_tag(token, "#q")
}

/// Returns the deterministic `#V<8hex>` tag of one Vault credential request.
pub(crate) fn vault_tag(request: Id) -> String {
    format!("#V{}", short_id_hex(request))
}

/// Parses a `#V<8hex>` token, case-insensitively, into its lowercase hex tag.
pub(crate) fn parse_vault_tag_token(token: &str) -> Option<String> {
    parse_prefixed_hex_tag(token, "#v")
}

/// Returns the deterministic `#T<8hex>` tag of one Takeover request.
pub(crate) fn takeover_tag(request: Id) -> String {
    format!("#T{}", short_id_hex(request))
}

/// Parses a `#T<8hex>` token, case-insensitively, into its lowercase hex tag.
pub(crate) fn parse_takeover_tag_token(token: &str) -> Option<String> {
    parse_prefixed_hex_tag(token, "#t")
}

/// Returns the lowercase eight-hex-digit tag suffix of one Skill draft: the
/// first eight characters of the draft's lowercase hex digest.
pub(crate) fn skill_draft_tag_hex(draft: &str) -> String {
    draft
        .chars()
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Returns the deterministic `#S<8hex>` tag of one Skill draft.
pub(crate) fn skill_draft_tag(draft: &str) -> String {
    format!("#S{}", skill_draft_tag_hex(draft))
}

/// Parses a `#S<8hex>` token, case-insensitively, into its lowercase hex tag.
///
/// The returned value has no `#S` prefix so callers compare it with the first
/// eight characters of a draft digest directly.
pub(crate) fn parse_skill_draft_tag_token(token: &str) -> Option<String> {
    parse_prefixed_hex_tag(token, "#s")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection() -> Id {
        Id::new()
    }

    #[test]
    fn a_lone_waiting_card_leaves_only_at_the_four_second_boundary() {
        let connection = connection();
        let mut batch = WaitingBatch::default();
        let card = Id::new();
        batch.push(connection, card, "approval", 1_000);
        assert!(batch.due(1_000 + WAITING_BATCH_WINDOW_US - 1).is_empty());
        assert_eq!(batch.len(), 1);
        assert_eq!(
            batch.due(1_000 + WAITING_BATCH_WINDOW_US),
            vec![(connection, vec!["approval"])]
        );
        assert_eq!(batch.len(), 0);
    }

    #[test]
    fn several_waiting_cards_in_one_window_merge_and_duplicates_drop() {
        let connection = connection();
        let mut batch = WaitingBatch::default();
        let first = Id::new();
        let second = Id::new();
        batch.push(connection, first, "one", 1_000);
        batch.push(connection, first, "duplicate", 2_000);
        batch.push(connection, second, "two", 3_000);
        assert_eq!(
            batch.due(1_000 + WAITING_BATCH_WINDOW_US),
            vec![(connection, vec!["one", "two"])]
        );
    }

    #[test]
    fn waiting_windows_are_separate_per_connection() {
        let first_connection = connection();
        let second_connection = connection();
        let mut batch = WaitingBatch::default();
        batch.push(first_connection, Id::new(), "first", 0);
        batch.push(second_connection, Id::new(), "second", 1_000_000);
        let due = batch.due(WAITING_BATCH_WINDOW_US);
        assert_eq!(due, vec![(first_connection, vec!["first"])]);
        assert_eq!(batch.len(), 1);
    }

    #[test]
    fn a_lone_terminal_result_flushes_after_sixty_seconds() {
        let connection = connection();
        let mut batch = TerminalBatch::default();
        assert!(batch.push(connection, 1, "completed", 1_000));
        assert!(batch.due(1_000 + TERMINAL_BATCH_QUIET_US - 1).is_empty());
        assert_eq!(
            batch.due(1_000 + TERMINAL_BATCH_QUIET_US),
            vec![(connection, vec!["completed"])]
        );
    }

    #[test]
    fn a_second_terminal_result_resets_the_quiet_deadline_within_ninety_seconds() {
        let connection = connection();
        let mut batch = TerminalBatch::default();
        batch.push(connection, 1, "first", 0);
        // The second result moves the quiet deadline to 90s, which still equals
        // the 90s cap from the first result.
        batch.push(connection, 2, "second", 30_000_000);
        assert!(batch.due(89_999_999).is_empty());
        assert_eq!(
            batch.due(90_000_000),
            vec![(connection, vec!["first", "second"])]
        );
    }

    #[test]
    fn the_maximum_window_caps_a_steady_stream_at_ninety_seconds() {
        let connection = connection();
        let mut batch = TerminalBatch::default();
        batch.push(connection, 1, "first", 0);
        batch.push(connection, 2, "second", 40_000_000);
        batch.push(connection, 3, "third", 70_000_000);
        let deadline = TERMINAL_BATCH_MAX_US;
        assert!(batch.due(deadline - 1).is_empty());
        assert_eq!(
            batch.due(deadline),
            vec![(connection, vec!["first", "second", "third"])]
        );
    }

    #[test]
    fn terminal_duplicates_drop_inside_the_window_and_after_a_flush() {
        let connection = connection();
        let mut batch = TerminalBatch::default();
        assert!(batch.push(connection, 7, "completed", 0));
        assert!(
            !batch.push(connection, 7, "completed", 10),
            "a redelivered transition is a duplicate"
        );
        assert_eq!(
            batch.due(TERMINAL_BATCH_QUIET_US),
            vec![(connection, vec!["completed"])]
        );
        assert!(
            !batch.push(connection, 7, "completed", TERMINAL_BATCH_QUIET_US + 1),
            "a recently delivered transition stays deduplicated"
        );
        assert!(
            batch.push(connection, 8, "failed", TERMINAL_BATCH_QUIET_US + 1),
            "a Task that reopened and ended again is a new transition"
        );
        assert!(batch.push(
            connection,
            7,
            "failed",
            TERMINAL_BATCH_QUIET_US + 1 + TERMINAL_SEEN_TTL_US + 1
        ));
    }

    #[test]
    fn a_due_flush_drops_expired_seen_entries_too() {
        let connection = connection();
        let mut batch = TerminalBatch::default();
        assert!(batch.push(connection, 7, "completed", 0));
        // A due call that flushes the window also clears the expired `seen`
        // entry, so the deduplication map cannot grow unbounded.
        assert_eq!(
            batch.due(TERMINAL_BATCH_QUIET_US),
            vec![(connection, vec!["completed"])]
        );
        assert_eq!(batch.seen.len(), 1);
        assert!(batch.due(TERMINAL_SEEN_TTL_US + 1).is_empty());
        assert!(batch.seen.is_empty());
    }

    #[test]
    fn a_stopping_space_keeps_only_the_cards_its_user_still_watches() {
        let connection = connection();
        let watched = Id::new();
        let left = Id::new();
        let mut batch = WaitingBatch::new(WAITING_ESCALATION_WINDOW_US);
        batch.push(connection, watched, "watched", 1_000);
        batch.push(connection, left, "left", 1_000);
        // A still-open window drains only the entry the caller keeps: the
        // User still holds a lease for the watched one.
        let drained = batch.drain_due_or(2_000, |entry| *entry == "left");
        assert_eq!(drained, vec![(connection, vec!["left"])]);
        assert_eq!(
            batch.drain_due_or(2_000, |_| true),
            vec![(connection, vec!["watched"])],
            "the kept entry stays buffered for a later flush"
        );
        assert_eq!(batch.len(), 0);

        // A window that already expired flushes whole, keep or not.
        let mut expired = WaitingBatch::new(WAITING_ESCALATION_WINDOW_US);
        expired.push(connection, Id::new(), "due", 0);
        assert_eq!(
            expired.drain_due_or(WAITING_ESCALATION_WINDOW_US, |_| false),
            vec![(connection, vec!["due"])]
        );
        assert_eq!(expired.len(), 0);
    }

    #[test]
    fn draining_a_stopping_space_returns_every_buffered_entry() {
        let first = connection();
        let second = connection();
        let mut waiting = WaitingBatch::default();
        waiting.push(first, Id::new(), "approval", 0);
        waiting.push(second, Id::new(), "question", 0);
        let mut drained = waiting.drain_all();
        drained.sort_by_key(|(connection, _)| *connection);
        assert_eq!(drained.len(), 2);
        assert_eq!(waiting.len(), 0);

        let mut terminal = TerminalBatch::default();
        terminal.push(first, 1, "completed", 0);
        assert_eq!(terminal.drain_all(), vec![(first, vec!["completed"])]);
        assert!(terminal.drain_all().is_empty());
    }

    #[test]
    fn a_question_tag_is_the_last_eight_hex_digits_of_its_id() {
        let question = Id::from_deterministic(1_700_000_000_000, &[b"question"]);
        let text = question.to_string();
        let tail: String = text
            .chars()
            .filter(|character| character.is_ascii_hexdigit())
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let expected = format!("#Q{}", tail.to_ascii_lowercase());
        assert_eq!(question_tag(question), expected);
        assert_eq!(question_tag_hex(question), tail.to_ascii_lowercase());
        assert_eq!(question_tag(question).len(), 10);
        assert_eq!(
            parse_question_tag_token(&expected.to_ascii_uppercase()),
            Some(question_tag_hex(question))
        );
        assert_eq!(
            parse_question_tag_token(&expected),
            Some(question_tag_hex(question))
        );
        assert_eq!(parse_question_tag_token("#Q1234"), None);
        assert_eq!(parse_question_tag_token("#Q1234567g"), None);
        assert_eq!(parse_question_tag_token("#A12345678"), None);

        let vault_id = Id::from_deterministic(1_700_000_000_000, &[b"vault"]);
        let vtag = vault_tag(vault_id);
        assert!(vtag.starts_with("#V") && vtag.len() == 10);
        assert_eq!(
            parse_vault_tag_token(&vtag.to_ascii_uppercase()),
            Some(short_id_hex(vault_id))
        );
        assert_eq!(parse_vault_tag_token("#T12345678"), None);

        let takeover_id = Id::from_deterministic(1_700_000_000_000, &[b"takeover"]);
        let ttag = takeover_tag(takeover_id);
        assert!(ttag.starts_with("#T") && ttag.len() == 10);
        assert_eq!(
            parse_takeover_tag_token(&ttag.to_ascii_uppercase()),
            Some(short_id_hex(takeover_id))
        );
        assert_eq!(parse_takeover_tag_token("#V12345678"), None);
    }

    #[test]
    fn a_skill_draft_tag_is_the_first_eight_hex_digits_of_its_digest() {
        let draft = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(skill_draft_tag_hex(draft), "01234567");
        assert_eq!(skill_draft_tag(draft), "#S01234567");
        assert_eq!(
            parse_skill_draft_tag_token("#S01234567"),
            Some("01234567".to_owned())
        );
        assert_eq!(
            parse_skill_draft_tag_token("#s01234567"),
            Some("01234567".to_owned())
        );
        assert_eq!(parse_skill_draft_tag_token("#S0123456"), None);
        assert_eq!(parse_skill_draft_tag_token("#S0123456g"), None);
        assert_eq!(parse_skill_draft_tag_token("#S012345678"), None);
        assert_eq!(parse_skill_draft_tag_token("#A01234567"), None);
        assert_eq!(parse_skill_draft_tag_token("#Q01234567"), None);
    }
}
