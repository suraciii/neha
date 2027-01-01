use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;
use crate::record::{AppContextEntry, Author, InFlightMode};
use crate::seq::Seq;
use crate::time::Timestamp;

/// The parameters of `message_send`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct MessageSend {
    /// The Chat to post in.
    pub chat: Id,
    /// The Message text, empty only when the Message carries no File.
    pub text: String,
    /// The first File the Message carries, for Clients written before `files`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// Every File the Message carries, in order.
    ///
    /// The Space accepts this list and the legacy `file`; when both are given
    /// they are merged into one canonical list with `file` first. A send that
    /// names only `file` carries that single File.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Id>,
    /// The directory this run works in; absent means the Bot's Workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether the User authorizes writing in that directory for this run
    /// alone.
    ///
    /// A request that names a directory must carry `true`: a Client written
    /// before the marker existed never sends it, so the Space refuses the
    /// request instead of recording a directory as a write root the User did
    /// not name for writing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_writable: Option<bool>,
    /// The User or Bot members this Message explicitly addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Id>,
    /// Whether the structured address names every Bot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_bots: bool,
    /// The Message this one replies to, within the same Conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Id>,
    /// How this Message behaves while its Bot's Run is working.
    ///
    /// Absent reads the caller's recorded preference, which is `steer` until
    /// the caller changes it. The override applies to this send alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight_mode: Option<InFlightMode>,
    /// The interactive apps' latest state to carry into the Runs this send
    /// starts. It is Model context, never a visible Chat Message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_context: Vec<AppContextEntry>,
    /// The UI locale the User reads, such as `zh-CN` or `en-US`.
    ///
    /// Absent when a Client written before the field existed sends. The Space
    /// records only the locales the UI ships and ignores every other value, so
    /// the raw tag never reaches a Run or its prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

/// The parameters of `group_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupCreate {
    /// The Group's name.
    pub name: String,
    /// A one-line description of what the Group is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The initial User members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<Id>,
    /// The initial Bot members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bots: Vec<Id>,
    /// Whether every User in the Space may read it.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub public: bool,
}

/// The parameters of `group_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupUpdate {
    /// The Group to change.
    pub group: Id,
    /// Its new name; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its new one-line description; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether the description goes back to none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_description: bool,
}

/// One Run a Message queued or resumed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DispatchTarget {
    /// A new Run queued behind the Bot's active Run in this Conversation.
    Queued {
        /// The Bot that works the Run.
        bot: Id,
        /// The Run.
        run: Id,
        /// The Run's place in this Conversation's queue for the Bot.
        position: u32,
        /// The normalized working directory, when the Run named one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// Whether this Run is queued at place 1 of its Conversation because
        /// the Bot already executes `max_concurrent_runs_per_bot` Runs in
        /// other Conversations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        busy_elsewhere: Option<bool>,
    },
    /// A Message steered a Run that was already active.
    Steered {
        /// The Bot that works the Run.
        bot: Id,
        /// The steered Run.
        run: Id,
    },
    /// A Message answered the Bot's open Question and resumed its Run.
    Answered {
        /// The Bot that asked.
        bot: Id,
        /// The resumed Run.
        run: Id,
        /// The answered Question.
        question: Id,
    },
    /// A Message arrived after the Bot's Question expired and resumed its Run.
    Expired {
        /// The Bot that asked.
        bot: Id,
        /// The resumed Run.
        run: Id,
        /// The expired Question.
        question: Id,
    },
}

impl DispatchTarget {
    /// The Bot that works the target Run.
    #[must_use]
    pub fn bot(&self) -> Id {
        match self {
            Self::Queued { bot, .. }
            | Self::Steered { bot, .. }
            | Self::Answered { bot, .. }
            | Self::Expired { bot, .. } => *bot,
        }
    }

    /// The target Run.
    #[must_use]
    pub fn run(&self) -> Id {
        match self {
            Self::Queued { run, .. }
            | Self::Steered { run, .. }
            | Self::Answered { run, .. }
            | Self::Expired { run, .. } => *run,
        }
    }
}

/// The immutable result of a Message send.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct MessageSendResult {
    /// The recorded Message.
    pub message: Id,
    /// The Account that sent the Message.
    pub sender: Id,
    /// Every Run the Message queued or resumed.
    pub targets: Vec<DispatchTarget>,
}

/// The parameters of `search`.
///
/// A search reads only what the caller can read: the caller's own Chats, the
/// Groups the caller belongs to, and the Bots the caller may use. Another
/// User's Chats, the Vault, and a Bot's memory are never read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct Search {
    /// The words to look for.
    pub query: String,
    /// Only this Chat's or Group's Messages and Files, or this Group's Canvas,
    /// when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    /// Only this Bot's Chat, and the Bot itself, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
    /// Only Messages that carry a File.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub file: bool,
    /// Only what the record holds at or after this time, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    /// Only what the record holds at or before this time, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    /// Widens each kind to older matches.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub older: bool,
    /// Reads only matches older than this cursor, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub before: Option<SearchCursor>,
}

/// One search kind's position in the record-cursor order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchSeqCursor {
    /// The last returned item's record cursor.
    pub seq: Seq,
    /// The last returned item's identifier.
    pub id: Id,
}

/// One search kind's position in the time order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchTimeCursor {
    /// The last returned item's time.
    pub at: Timestamp,
    /// The last returned item's identifier.
    pub id: Id,
}

/// Where one search page ended for each kind it returned.
///
/// A client passes the `next_cursor` of one answer back as `before` to read
/// older matches: each kind continues strictly after the position its group
/// ended at, so no result repeats and a crowded kind cannot starve another.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchCursor {
    /// The last Message shown, ordered by `(seq, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<SearchSeqCursor>,
    /// The last File shown, ordered by `(seq, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file: Option<SearchSeqCursor>,
    /// The last Page shown, ordered by `(updated, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub page: Option<SearchTimeCursor>,
    /// The last Bot shown, ordered by `(created, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bot: Option<SearchTimeCursor>,
    /// The last Group shown, ordered by `(created, id)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub group: Option<SearchTimeCursor>,
    /// The last Board or Board Canvas result, ordered by time then id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub board: Option<SearchTimeCursor>,
    /// The last Group Canvas result, ordered by time then id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub canvas: Option<SearchTimeCursor>,
}

/// The kind of thing a search matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    /// A Message, matched by its text.
    Message,
    /// A File, matched by its name.
    File,
    /// A Page, matched by its title.
    Page,
    /// A Bot, matched by its name.
    Bot,
    /// A Group, matched by its name.
    Group,
    /// A Board, matched by its name.
    Board,
    /// A Group or Board Canvas, matched by its content.
    Canvas,
}

/// One match, and the place to open it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchResult {
    /// The Message, File, Bot, or Group that matched.
    pub id: Id,
    /// The Chat or Group the result opens in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Id>,
    /// The Message to open at, when the result is a Message or a File.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Id>,
    /// The name of a File, Bot, or Group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What the record says around the words that matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// Who wrote it, when a User or a Bot did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
    /// The User a Bot acted for, when a Bot wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting: Option<Id>,
    /// When the record holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    /// Whether the Thread holding this Message or File is archived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub archived: Option<bool>,
}

/// The matches of one kind, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchGroup {
    /// What the group holds.
    pub kind: SearchKind,
    /// The matches of this kind, newest first.
    pub results: Vec<SearchResult>,
    /// Whether older matches of this kind exist beyond `results`.
    pub more: bool,
}

/// The answer to `search`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchResults {
    /// The matches the search found, one group per kind, newest first.
    ///
    /// A kind the search matched nothing of has no group.
    pub groups: Vec<SearchGroup>,
    /// The cursor to pass as `before` for the next (older) page, when some
    /// group has older matches left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_cursor: Option<SearchCursor>,
}
