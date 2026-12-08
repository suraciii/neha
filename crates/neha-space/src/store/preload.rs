//! The historical state a commit batch reads before reducing its events.
//!
//! The live State still carries every File today. A Space that unloads that
//! history instead reads the Files one batch's reducer will point-read from the
//! projection, before the append transaction opens. The preload records the
//! projection snapshot's cursor and manifest, so [`crate::commit::CommitPlan`]
//! can refuse a snapshot that is not the plan's expected sequence.
//!
//! A File is keyed by `(id, chat)`: one ID may exist in two Conversations, so a
//! point read names both. `proj_file_scopes` stores exactly that key, which
//! means a requested Conversation's row proves that attachment and a missing
//! row is the File being absent from that Conversation, not an unprovable one.
//! A whole Conversation's File scope is complete when the reader fetched it in
//! one snapshot, so a Conversation cascade either removes every File or fails
//! as a whole before it changes anything.
//!
//! A cascade that deletes a Bot or removes a User also deletes Runs. The
//! reducer may not scan the resident Run history for them once that history is
//! unloaded, so the preload names the Runs each cascade scope removes: the
//! projection is asked with the same predicate the projection and entity
//! writers apply (#657), and the reducer deletes those typed ids instead of
//! retaining the Run map.
//!
//! Only File history and the cascaded Run ids are preloaded at this stage. A
//! batch that point-reads another historical collection needs that collection's
//! own preload entries; `ReadSet::all()` remains the production build's mode
//! until then.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashSet};

use neha::id::Id;
use neha::record::{EventData, EventDraft, EventKind};
use neha::seq::Seq;

use crate::projection::{HOT_STATE_MANIFEST_VERSION, RunScope};
use crate::state::{FileView, HistoryCollection, ReadSet, State};

use super::StoreError;

/// The largest ID or scope set one preload statement binds.
///
/// SQLite caps a statement at 999 variables; PostgreSQL has a larger but still
/// finite cap. Chunking at the same size keeps both backends on the same rows.
pub(crate) const PRELOAD_CHUNK: usize = 500;

/// The largest exact `(chat, file)` pair set one point-read statement binds.
///
/// A pair costs two binds; staying under 800 variables keeps SQLite's 999
/// variable cap while PostgreSQL accepts the same statements.
pub(crate) const PRELOAD_PAIR_CHUNK: usize = 400;

/// Why a projection snapshot could not serve a preload.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PreloadError {
    /// The projection could not be read.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// This reader has no projection rows to serve a preload.
    #[error("this record reader does not support preloads")]
    Unsupported,
    /// The projection marker does not certify the File-scope table.
    ///
    /// A version 2 manifest was written before `proj_file_scopes` existed, so
    /// its rows cannot be trusted for a preload. The Space must rebuild.
    #[error("the projection manifest does not certify File scopes; restart to rebuild projections")]
    Untrusted,
    /// The projection cursor is not recorded, so no snapshot can be validated.
    #[error("the projection cursor is not recorded")]
    MissingCursor,
}

impl From<sqlx::Error> for PreloadError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(StoreError::from(error))
    }
}

/// The Files, cascade Runs, and watermark one commit batch needs from one
/// projection snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreloadRequest {
    /// The base State's last applied sequence.
    pub(crate) expected_seq: Seq,
    /// The File identifiers the batch's events name.
    ///
    /// Point reads are expressed by [`Self::read_set`]; a File ID alone cannot
    /// prove which Conversation's row the batch may read, so the reader never
    /// fetches rows by ID alone.
    pub(crate) file_ids: BTreeSet<Id>,
    /// The Conversations whose complete File scope the batch's cascades touch.
    pub(crate) file_scopes: BTreeSet<Id>,
    /// The historical point reads the batch's reducer may make.
    pub(crate) read_set: ReadSet,
    /// The Run-deletion scopes the batch's cascades remove.
    ///
    /// One batch may carry several cascades (two deleted Bots, or a User
    /// removal beside a Bot deletion), so the scopes stay separate: the
    /// reducer deletes the Runs of its own event and never another event's.
    pub(crate) run_scopes: Vec<RunScope>,
}

impl PreloadRequest {
    /// Derives the Files one batch may read from the base State and its drafts.
    ///
    /// `FileAdded` and a `MessageAdded`'s File and Card File name rows by ID.
    /// `UserRemoved` and `BotDeleted` cascade over the private Chats they own,
    /// so those whole File scopes must be complete. `proj_file_scopes` can
    /// serve a scope without enumerating it from the base, so a partially
    /// loaded base File history does not weaken the request: the reader either
    /// proves the whole scope or fails before the reducer runs.
    ///
    /// The same pass states the Run-deletion scope of each `UserRemoved` and
    /// `BotDeleted` in event order: the private Chats that exist when the
    /// removal applies, and for a Bot deletion the Bot itself. That is the
    /// predicate `projection::run_scopes` (#657) and the SQL writers apply, so
    /// the reader can name the Runs without a resident Run view.
    ///
    /// A draft that does not decode names nothing: the reducer rejects that
    /// batch, so no preloaded row could make it commit. This build has no
    /// File-deletion event kind: a File leaves the record only with the
    /// Conversation cascades above.
    pub(crate) fn for_batch(base: &State, expected_seq: Seq, drafts: &[EventDraft]) -> Self {
        let mut request = Self {
            expected_seq,
            file_ids: BTreeSet::new(),
            file_scopes: BTreeSet::new(),
            read_set: ReadSet::default(),
            run_scopes: Vec::new(),
        };
        // Both cascades apply to the Chats that exist when the removal event
        // runs, so one event-ordered Chat map states the File scopes and the
        // Run scopes together. This mirrors `projection::run_scopes` (#657).
        // A batch with no cascade pays no Chat copy at all.
        let cascades = drafts
            .iter()
            .any(|draft| matches!(draft.kind, EventKind::BotDeleted | EventKind::UserRemoved));
        let mut chats = if cascades {
            base.chats
                .iter()
                .map(|(chat, view)| (*chat, (view.owner, view.bot)))
                .collect::<BTreeMap<_, _>>()
        } else {
            BTreeMap::new()
        };
        let mut file_scopes = BTreeSet::new();
        for draft in drafts {
            let Ok(data) = draft.kind.decode(&draft.data) else {
                continue;
            };
            match data {
                EventData::FileAdded(added) => request.file(added.chat, added.file),
                EventData::MessageAdded(added) => {
                    if let Some(file) = added.file {
                        request.file(added.chat, file);
                    }
                    if let Some(file) = added.card.and_then(|card| card.file) {
                        request.file(added.chat, file);
                    }
                }
                EventData::ChatCreated(added) if cascades => {
                    chats.insert(added.chat, (added.owner, added.bot));
                }
                EventData::UserRemoved(removed) => {
                    let chats = take_chats(&mut chats, |(owner, _)| *owner == removed.user);
                    file_scopes.extend(chats.iter().copied());
                    request.run_scopes.push(RunScope::Chats(chats));
                }
                EventData::BotDeleted(deleted) => {
                    let chats = take_chats(&mut chats, |(_, bot)| *bot == deleted.bot);
                    file_scopes.extend(chats.iter().copied());
                    request.run_scopes.push(RunScope::Bot {
                        bot: deleted.bot,
                        chats,
                    });
                }
                _ => {}
            }
        }
        request.file_scopes = file_scopes;
        request
    }

    fn file(&mut self, chat: Id, file: Id) {
        self.file_ids.insert(file);
        self.read_set.insert_file(file, chat);
    }
}

/// Removes and returns the sorted Chats one cascade event deletes.
fn take_chats(
    chats: &mut BTreeMap<Id, (Id, Id)>,
    mut matches: impl FnMut(&(Id, Id)) -> bool,
) -> Vec<Id> {
    let taken = chats
        .iter()
        .filter_map(|(chat, view)| matches(view).then_some(*chat))
        .collect::<Vec<_>>();
    for chat in &taken {
        chats.remove(chat);
    }
    taken
}

/// The exact point reads one preload fetches, in deterministic bind order.
pub(crate) fn requested_pairs(request: &PreloadRequest) -> Vec<(Id, Id)> {
    let mut pairs = request.read_set.files().collect::<Vec<_>>();
    pairs.sort_unstable();
    pairs
}

/// One projection snapshot's preloaded Files and cascade Runs, and the cursor
/// they describe.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PreloadBatch {
    /// The projection cursor the rows were read at.
    pub(crate) watermark: Seq,
    /// Whether the reader observed a different cursor than the request named.
    /// A stale batch carries no usable rows and every plan must reject it,
    /// even when the requested sequence has since caught up to the observed
    /// one: the snapshot describes a different record position.
    pub(crate) stale: bool,
    /// The projected Files, keyed by ID and Conversation.
    pub(crate) files: HistoryCollection<FileView>,
    /// The Conversations whose whole File scope is resident.
    pub(crate) complete_file_scopes: HashSet<Id>,
    /// The historical point reads the rows make available.
    pub(crate) read_set: ReadSet,
    /// The Runs each cascade scope removes, as the projection named them.
    ///
    /// Keyed by the event's scope because one batch may remove Runs for
    /// several cascades and the reducer must delete only its own event's Runs.
    pub(crate) run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
    /// The still-active Runs of each Bot scope's own Bot.
    ///
    /// A Bot deletion refuses a cascade that would remove a live Run without
    /// reading a resident Run view. Only the Bot's own Runs may refuse it, so
    /// the reader filters this subset by the scope's `bot_id`; a Chat scope
    /// carries none.
    pub(crate) active_run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
}

impl PreloadBatch {
    /// Assembles a batch from an already validated row set.
    ///
    /// Rows are keyed by `(id, chat)`, so an ID read in another Conversation
    /// does not satisfy this Conversation's point read. Every returned row is
    /// added to the read set; `complete_file_scopes` names the scopes the
    /// reader fetched in full, including scopes with no Files.
    pub(crate) fn new(
        watermark: Seq,
        mut read_set: ReadSet,
        rows: impl IntoIterator<Item = FileView>,
        complete_file_scopes: HashSet<Id>,
    ) -> Self {
        let mut files = BTreeMap::new();
        for row in rows {
            read_set.insert_file(row.id, row.chat);
            files.insert((row.id, row.chat), row);
        }
        Self {
            watermark,
            stale: false,
            files: HistoryCollection::preloaded(
                files.into_values(),
                complete_file_scopes.iter().copied(),
            ),
            complete_file_scopes,
            read_set,
            run_ids: BTreeMap::new(),
            active_run_ids: BTreeMap::new(),
        }
    }

    /// Adds the typed Runs one cascade scope removes.
    #[must_use]
    pub(crate) fn with_run_ids(
        mut self,
        run_ids: impl IntoIterator<Item = (RunScope, BTreeSet<Id>)>,
    ) -> Self {
        for (scope, ids) in run_ids {
            self.run_ids.entry(scope).or_default().extend(ids);
        }
        self
    }

    /// Adds the still-active Runs of each cascade scope.
    #[must_use]
    pub(crate) fn with_active_run_ids(
        mut self,
        active_run_ids: impl IntoIterator<Item = (RunScope, BTreeSet<Id>)>,
    ) -> Self {
        for (scope, ids) in active_run_ids {
            self.active_run_ids.entry(scope).or_default().extend(ids);
        }
        self
    }

    /// Assembles a batch from one projection snapshot's row set.
    ///
    /// The reader fetched each requested scope in full and every requested ID
    /// by exact key, so a requested `(file, chat)` without a row is `Absent`
    /// rather than unloaded, and a returned row always belongs to its own
    /// Conversation. A whole scope is complete once its query succeeded. The
    /// `run_ids` are the reader's `proj_runs` result for each cascade scope,
    /// keyed by that scope; `active_run_ids` names the Bot's own live Runs there.
    pub(crate) fn from_projection(
        watermark: Seq,
        request: PreloadRequest,
        rows: impl IntoIterator<Item = FileView>,
        run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
        active_run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
    ) -> Self {
        let complete_file_scopes = request.file_scopes.into_iter().collect::<HashSet<_>>();
        Self::new(watermark, request.read_set, rows, complete_file_scopes)
            .with_run_ids(run_ids)
            .with_active_run_ids(active_run_ids)
    }

    /// The empty batch reported when the projection is not at the request's
    /// expected sequence. `CommitPlan` rejects it before reducing anything.
    pub(crate) fn stale(watermark: Seq, read_set: ReadSet) -> Self {
        Self {
            watermark,
            stale: true,
            files: HistoryCollection::preloaded(
                std::iter::empty::<FileView>(),
                std::iter::empty::<Id>(),
            ),
            complete_file_scopes: HashSet::new(),
            read_set,
            run_ids: BTreeMap::new(),
            active_run_ids: BTreeMap::new(),
        }
    }
}

/// Validates the marker pair a preload read from one projection snapshot.
///
/// The manifest must certify the File-scope table, otherwise the rows cannot be
/// distinguished from a projection written before that table existed.
pub(crate) fn projection_snapshot(
    cursor: Option<&str>,
    manifest: Option<&str>,
) -> Result<Seq, PreloadError> {
    if manifest != Some(HOT_STATE_MANIFEST_VERSION) {
        return Err(PreloadError::Untrusted);
    }
    let cursor = cursor.ok_or(PreloadError::MissingCursor)?;
    cursor
        .parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| {
            PreloadError::Store(StoreError::Corrupt(
                "the projection cursor is not a cursor".to_owned(),
            ))
        })
}

#[cfg(test)]
mod tests {
    use neha::record::{Author, EventKind};
    use neha::time::Timestamp;
    use serde_json::json;

    use super::*;
    use crate::state::{ChatStatus, ChatView, HistoryCollection};

    fn seq(value: i64) -> Seq {
        Seq::from_i64(value).unwrap()
    }

    fn chat_view(owner: Id, bot: Id) -> ChatView {
        ChatView {
            id: Id::new(),
            owner,
            bot,
            status: ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
        }
    }

    fn draft(kind: EventKind, data: serde_json::Value) -> EventDraft {
        EventDraft::new(kind, Author::User(Id::new()), data)
    }

    fn file_added(file: Id, chat: Id) -> EventDraft {
        draft(
            EventKind::FileAdded,
            json!({
                "file": file,
                "chat": chat,
                "name": "report.csv",
                "media_type": "text/csv",
                "size": 1,
                "sha256": "a".repeat(64),
            }),
        )
    }

    fn file_view(channel: Id, id: Id) -> FileView {
        FileView {
            id,
            chat: channel,
            name: "report.csv".to_owned(),
            media_type: "text/csv".to_owned(),
            size: 1,
            sha256: "a".repeat(64),
            author: Author::User(Id::new()),
            acting: None,
            at: Timestamp::UNIX_EPOCH,
            seq: seq(1),
        }
    }

    fn preload_request(
        expected: i64,
        ids: impl IntoIterator<Item = Id>,
        scopes: impl IntoIterator<Item = Id>,
        pairs: &[(Id, Id)],
    ) -> PreloadRequest {
        let mut read_set = ReadSet::default();
        for (file, chat) in pairs {
            read_set.insert_file(*file, *chat);
        }
        PreloadRequest {
            expected_seq: seq(expected),
            file_ids: ids.into_iter().collect(),
            file_scopes: scopes.into_iter().collect(),
            read_set,
            run_scopes: Vec::new(),
        }
    }

    #[test]
    fn for_batch_derives_file_ids_scopes_and_point_reads() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let (owned, shared, foreign, pending) = (Id::new(), Id::new(), Id::new(), Id::new());
        let (direct, carried, card, foreign_file) = (Id::new(), Id::new(), Id::new(), Id::new());

        let mut base = State::default();
        base.chats.insert(owned, chat_view(member, bot));
        base.chats.insert(shared, chat_view(owner, bot));
        base.chats.insert(foreign, chat_view(owner, other_bot));

        let drafts = vec![
            file_added(direct, owned),
            draft(
                EventKind::MessageAdded,
                json!({"message": Id::new(), "chat": owned, "text": "hi", "file": carried}),
            ),
            draft(
                EventKind::MessageAdded,
                json!({
                    "message": Id::new(),
                    "chat": shared,
                    "text": "",
                    "card": {"kind": "app", "file": card},
                }),
            ),
            draft(
                EventKind::ChatCreated,
                json!({"chat": pending, "owner": member, "bot": bot}),
            ),
            draft(
                EventKind::UserRemoved,
                json!({"user": member, "owner": owner}),
            ),
            draft(
                EventKind::BotDeleted,
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            ),
            draft(
                EventKind::FileAdded,
                json!({
                    "file": foreign_file,
                    "chat": foreign,
                    "name": "away.csv",
                    "media_type": "text/csv",
                    "size": 1,
                    "sha256": "a".repeat(64),
                }),
            ),
        ];

        let request = PreloadRequest::for_batch(&base, seq(9), &drafts);

        assert_eq!(request.expected_seq, seq(9));
        assert_eq!(
            request.file_ids,
            BTreeSet::from([direct, carried, card, foreign_file])
        );
        assert_eq!(
            request.file_scopes,
            BTreeSet::from([owned, shared, pending])
        );
        assert!(request.read_set.allows_file(direct, owned));
        assert!(request.read_set.allows_file(carried, owned));
        assert!(request.read_set.allows_file(card, shared));
        assert!(!request.read_set.allows_file(carried, shared));
    }

    #[test]
    fn for_batch_requests_a_cascade_scope_even_with_a_partial_base() {
        let owner = Id::new();
        let member = Id::new();
        let chat = Id::new();
        let mut base = State::default();
        base.chats.insert(chat, chat_view(member, Id::new()));
        base.files = HistoryCollection::preloaded([], []);
        let drafts = [draft(
            EventKind::UserRemoved,
            json!({"user": member, "owner": owner}),
        )];

        let request = PreloadRequest::for_batch(&base, seq(9), &drafts);

        assert_eq!(request.file_scopes, BTreeSet::from([chat]));
        assert!(request.file_ids.is_empty());
    }

    #[test]
    fn for_batch_reports_an_undecodable_draft_as_no_files() {
        let base = State::default();
        let request =
            PreloadRequest::for_batch(&base, Seq::ZERO, &[draft(EventKind::FileAdded, json!({}))]);
        assert!(request.file_ids.is_empty());
        assert!(request.file_scopes.is_empty());
        assert!(request.run_scopes.is_empty());
        assert_eq!(request.read_set, ReadSet::default());
    }

    #[test]
    fn for_batch_derives_cascade_run_scopes_in_event_order() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let (bot_chat, member_chat, pending) = (Id::new(), Id::new(), Id::new());
        let mut base = State::default();
        base.chats.insert(bot_chat, chat_view(owner, bot));
        base.chats.insert(member_chat, chat_view(member, other_bot));
        let drafts = vec![
            // A Chat the same batch creates belongs to the member when the
            // removal applies, so it is removed with their earlier Chat.
            draft(
                EventKind::ChatCreated,
                json!({"chat": pending, "owner": member, "bot": bot}),
            ),
            draft(
                EventKind::UserRemoved,
                json!({"user": member, "owner": owner}),
            ),
            draft(
                EventKind::BotDeleted,
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            ),
        ];

        let request = PreloadRequest::for_batch(&base, seq(9), &drafts);

        let mut member_chats = vec![member_chat, pending];
        member_chats.sort_unstable();
        assert_eq!(
            request.run_scopes,
            vec![
                RunScope::Chats(member_chats),
                RunScope::Bot {
                    bot,
                    chats: vec![bot_chat],
                },
            ]
        );
        // The File scopes cascade over the same event-time Chats.
        assert_eq!(
            request.file_scopes,
            BTreeSet::from([member_chat, pending, bot_chat])
        );
    }

    #[test]
    fn a_preload_batch_keys_run_ids_by_cascade_scope() {
        let (bot, chat_a, chat_b) = (Id::new(), Id::new(), Id::new());
        let (first, second, third) = (Id::new(), Id::new(), Id::new());
        let bot_scope = RunScope::Bot {
            bot,
            chats: vec![chat_a],
        };
        let chat_scope = RunScope::Chats(vec![chat_b]);
        let batch = PreloadBatch::new(
            seq(4),
            ReadSet::default(),
            std::iter::empty::<FileView>(),
            HashSet::new(),
        )
        .with_run_ids([
            (bot_scope.clone(), BTreeSet::from([first, second])),
            (chat_scope.clone(), BTreeSet::from([third])),
        ])
        .with_active_run_ids([(bot_scope.clone(), BTreeSet::from([first]))]);

        assert_eq!(
            batch.run_ids.get(&bot_scope),
            Some(&BTreeSet::from([first, second]))
        );
        assert_eq!(
            batch.run_ids.get(&chat_scope),
            Some(&BTreeSet::from([third]))
        );
        assert_eq!(
            batch.active_run_ids.get(&bot_scope),
            Some(&BTreeSet::from([first]))
        );
        assert!(!batch.active_run_ids.contains_key(&chat_scope));
        let stale = PreloadBatch::stale(seq(6), ReadSet::default());
        assert!(stale.run_ids.is_empty());
        assert!(stale.active_run_ids.is_empty());
    }

    #[test]
    fn a_batch_keys_files_by_conversation_and_deduplicates_rows() {
        let (one, two) = (Id::new(), Id::new());
        let file = Id::new();
        let mut read_set = ReadSet::default();
        read_set.insert_file(file, one);
        read_set.insert_file(file, two);

        let batch = PreloadBatch::new(
            seq(4),
            read_set,
            [
                file_view(one, file),
                file_view(two, file),
                file_view(one, file),
            ],
            HashSet::from([one]),
        );

        assert_eq!(batch.watermark, seq(4));
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.files.get_keyed(&(file, one)).unwrap().chat, one);
        assert_eq!(batch.files.get_keyed(&(file, two)).unwrap().chat, two);
        assert_eq!(batch.complete_file_scopes, HashSet::from([one]));
        assert!(batch.read_set.allows_file(file, one));
        assert!(batch.read_set.allows_file(file, two));
    }

    #[test]
    fn a_requested_scope_is_complete_even_when_it_holds_no_files() {
        let (chat, file) = (Id::new(), Id::new());
        let batch = PreloadBatch::from_projection(
            seq(3),
            preload_request(3, [file], [chat], &[]),
            [],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert!(batch.files.is_empty());
        assert_eq!(batch.complete_file_scopes, HashSet::from([chat]));
        assert!(!batch.read_set.allows_file(file, chat));
    }

    #[test]
    fn a_file_known_only_by_id_without_any_row_stays_absent() {
        let file = Id::new();
        let batch = PreloadBatch::from_projection(
            seq(3),
            preload_request(3, [file], [], &[]),
            [],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert!(batch.files.is_empty());
        assert!(batch.complete_file_scopes.is_empty());
        assert!(!batch.read_set.allows_file(file, Id::new()));
    }

    #[test]
    fn one_file_id_serves_both_conversations_that_hold_it() {
        let (chat_a, chat_b) = (Id::new(), Id::new());
        let file = Id::new();
        let request = preload_request(
            3,
            [file],
            [chat_a, chat_b],
            &[(file, chat_a), (file, chat_b)],
        );
        let batch = PreloadBatch::from_projection(
            seq(3),
            request,
            [file_view(chat_a, file), file_view(chat_b, file)],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.files.get_keyed(&(file, chat_a)).unwrap().chat, chat_a);
        assert_eq!(batch.files.get_keyed(&(file, chat_b)).unwrap().chat, chat_b);
        assert_eq!(batch.complete_file_scopes, HashSet::from([chat_a, chat_b]));
    }

    #[test]
    fn projection_snapshot_requires_the_manifest_and_cursor() {
        assert_eq!(
            projection_snapshot(Some("3"), Some(HOT_STATE_MANIFEST_VERSION)).unwrap(),
            seq(3)
        );
        assert!(matches!(
            projection_snapshot(Some("3"), Some("2")).unwrap_err(),
            PreloadError::Untrusted
        ));
        assert!(matches!(
            projection_snapshot(Some("3"), None).unwrap_err(),
            PreloadError::Untrusted
        ));
        assert!(matches!(
            projection_snapshot(None, Some(HOT_STATE_MANIFEST_VERSION)).unwrap_err(),
            PreloadError::MissingCursor
        ));
    }

    #[test]
    fn a_stale_snapshot_is_marked_and_carries_no_rows() {
        let batch = PreloadBatch::stale(seq(6), ReadSet::default());
        assert!(batch.stale);
        assert_eq!(batch.watermark, seq(6));
        assert!(batch.files.is_empty());
        assert!(batch.complete_file_scopes.is_empty());
    }
}
