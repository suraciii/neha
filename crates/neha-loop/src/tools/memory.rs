//! The record tools the loop answers itself: memory, history, Group
//! threads and Canvas, the Library, and the plan, with the schemas,
//! calls, and parsers of each.

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{
    MAX_GROUP_CANVAS_BYTES, MAX_SUMMON_REASON_CHARS, MAX_SUMMON_TARGETS, PlanEntry, PlanState,
    SummonKind, validate_summon_reason,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::tool::{
    CANVAS_READ, FORGET, GROUP_READ, GROUP_SEARCH, LIBRARY_SEARCH, LIST_MEMORIES, PING_USER, PLAN,
    READ_HISTORY, REMEMBER, SEARCH_HISTORY,
};
use serde::Deserialize;
use serde_json::json;

use crate::model::ToolSpec;

use super::EmptyArguments;
#[cfg(test)]
use super::{
    AUTOMATION_CREATE, AUTOMATION_UPDATE, AutomationCall, Call, NAMES, RECORD_NAMES, SpaceCall,
    automation_specs, is_memory, parse, specs,
};

/// Both Group Record tools, in the order they are offered.
pub const GROUP_NAMES: [&str; 2] = [GROUP_READ, GROUP_SEARCH];
/// The Record tool that edits a Group's shared Markdown Canvas.
pub const CANVAS_EDIT: &str = "canvas_edit";
/// Both Canvas Record tools, in the order they are offered.
pub const CANVAS_NAMES: [&str; 2] = [CANVAS_READ, CANVAS_EDIT];

/// What one memory tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryCall {
    /// Write one entry, replacing the entries it names.
    Remember {
        /// Its kind.
        kind: MemoryKind,
        /// Where it applies.
        ///
        /// `None` lets the conversation decide, which is what a Model call
        /// does. A recorded call may name the scope it was written with.
        scope: Option<MemoryScope>,
        /// Its text.
        text: String,
        /// The entries it replaces.
        replaces: Vec<Id>,
    },
    /// Remove the entries an id or a text names.
    Forget {
        /// The entries to remove.
        ids: Vec<Id>,
        /// The exact text of one entry to remove.
        text: Option<String>,
    },
    /// Read the entries that apply in the conversation.
    List,
    /// Search earlier Messages, or list a Group's recent Threads.
    SearchHistory(SearchHistoryCall),
    /// Read earlier Messages, or one recorded tool result.
    ReadHistory(ReadHistoryCall),
    /// List a Group's recent Threads, or read one Thread.
    GroupRead(GroupReadCall),
    /// Search a Group's history.
    GroupSearch(GroupSearchCall),
    /// Find the Bot's Files and Pages by name or title.
    LibrarySearch(LibrarySearchCall),
    /// Read a Group's shared Markdown Canvas.
    CanvasRead {
        /// A Group or Board to read from a 1:1 Chat, when the call names one.
        group: Option<Id>,
    },
    /// Edit a Group's shared Markdown Canvas under its revision.
    CanvasEdit(CanvasEditCall),
    /// Attach a soft summon to the final Message of this Run.
    PingUser {
        /// What the User is asked to do.
        kind: SummonKind,
        /// A short reason shown only in the app.
        reason: String,
        /// Explicit target Users; empty targets the acting User.
        users: Vec<Id>,
    },
}

/// The most words one `search_history` call matches.
pub const MAX_HISTORY_TERMS: usize = 8;

/// The longest `search_history` query, in UTF-8 bytes.
pub const MAX_HISTORY_QUERY_BYTES: usize = 256;

/// The most Messages one `read_history` window returns.
pub const MAX_HISTORY_MESSAGES: usize = 40;

/// The Messages one `read_history` window returns when it names no limit.
pub const DEFAULT_HISTORY_MESSAGES: usize = 20;

/// The longest recorded tool result one `read_history` call reads.
pub const MAX_HISTORY_RESULT_BYTES: usize = 24 * 1024;

/// The bytes one `read_history` call reads when it names no limit.
pub const DEFAULT_HISTORY_RESULT_BYTES: usize = 16 * 1024;

/// The longest tool-call identifier `read_history` accepts.
pub const MAX_HISTORY_CALL_ID_BYTES: usize = 256;

/// The most Group Threads one `group_read` call lists.
pub const MAX_GROUP_THREADS: usize = 50;

/// The Group Threads one `group_read` call lists when it names no limit.
pub const DEFAULT_GROUP_THREADS: usize = 20;

/// The most Messages one `group_read` Thread read returns.
pub const MAX_GROUP_MESSAGES: usize = 100;

/// The Messages one `group_read` Thread read returns when it names no limit.
pub const DEFAULT_GROUP_MESSAGES: usize = 50;

/// The most matches one `group_search` call returns.
pub const MAX_GROUP_MATCHES: usize = 30;

/// The matches one `group_search` call returns when it names no limit.
pub const DEFAULT_GROUP_MATCHES: usize = 10;

/// The writer a history search may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryAuthor {
    /// A User.
    User,
    /// A Bot.
    Bot,
}

/// What one `search_history` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHistoryCall {
    /// The words every match must hold, in the order the Model wrote them; an
    /// empty list lists a Group's Threads or a Chat's recent Messages.
    pub terms: Vec<String>,
    /// One Group Thread to search, when the call names it.
    pub thread: Option<Id>,
    /// One writer kind to match, when the call names it.
    pub author: Option<HistoryAuthor>,
    /// The earliest time a match may carry.
    pub since: Option<Timestamp>,
    /// The latest time a match may carry.
    pub until: Option<Timestamp>,
    /// The cursor every match stays older than.
    pub before_seq: Option<Seq>,
    /// How many matches to return.
    pub limit: usize,
}

/// What one `group_read` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupReadCall {
    /// A Group or Board to read from a 1:1 Chat, when the call names one.
    pub group: Option<Id>,
    /// One Group Thread to read, when the call names it.
    pub thread: Option<Id>,
    /// How many Threads or Messages to return.
    pub limit: usize,
    /// The cursor every Thread or Message stays older than.
    pub before: Option<Seq>,
}

/// What one `group_search` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupSearchCall {
    /// A Group or Board to search from a 1:1 Chat, when the call names one.
    pub group: Option<Id>,
    /// The words every match must hold, in the order the Model wrote them.
    pub terms: Vec<String>,
    /// How many matches to return.
    pub limit: usize,
}

/// The most items one `library_search` call returns.
pub const MAX_LIBRARY_RESULTS: usize = 20;

/// The items one `library_search` call returns when it names no limit.
pub const DEFAULT_LIBRARY_RESULTS: usize = 10;

/// The Library items one `library_search` call looks through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryKind {
    /// Files and Pages.
    All,
    /// Files only.
    File,
    /// Pages only.
    Page,
}

/// What one `library_search` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibrarySearchCall {
    /// A Group or Board to search from a 1:1 Chat, when the call names one.
    pub group: Option<Id>,
    /// The text a File name or Page title must hold, trimmed; empty lists
    /// the recent items instead.
    pub query: String,
    /// Which kinds of items to return.
    pub kind: LibraryKind,
    /// How many items to return.
    pub limit: usize,
}

/// What one `canvas_edit` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasEditCall {
    /// A Group or Board to edit from a 1:1 Chat, when the call names one.
    pub group: Option<Id>,
    /// The Canvas revision the Model read.
    pub expected_revision: u64,
    /// The exact text to replace, when the edit changes one occurrence.
    pub old_text: Option<String>,
    /// Its replacement, or the whole Canvas when `old_text` is absent.
    pub new_text: String,
}

/// What one `read_history` call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadHistoryCall {
    /// A window of the conversation's original Messages.
    Window {
        /// The cursor to center the window on.
        around_seq: Option<Seq>,
        /// The cursor every Message stays newer than.
        after_seq: Option<Seq>,
        /// The cursor every Message stays older than.
        before_seq: Option<Seq>,
        /// One Group Thread to read, when the call names it.
        thread: Option<Id>,
        /// How many Messages to return.
        limit: usize,
    },
    /// The original result of one tool call this Run made.
    Result {
        /// The tool-call identifier.
        call: String,
        /// The bytes to skip.
        offset: usize,
        /// The bytes to return.
        limit: usize,
    },
}

/// What one plan tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanCall {
    /// The whole list; an empty list clears the plan.
    pub entries: Vec<PlanEntry>,
}

/// The text the Model reads for one plan write.
///
/// The plan's list is what the record keeps; the answer is derived from it the
/// same way every time, so a replay returns the result the Model read first.
#[must_use]
pub fn plan_output(entries: &[PlanEntry]) -> String {
    if entries.is_empty() {
        return "Plan cleared.".to_owned();
    }
    let done = entries
        .iter()
        .filter(|entry| entry.state == PlanState::Done)
        .count();

    format!("Plan updated: {done} of {} done.", entries.len())
}

/// Schema of `canvas_edit`.
#[must_use]
pub fn canvas_edit_spec() -> ToolSpec {
    ToolSpec {
        name: CANVAS_EDIT.to_owned(),
        description: "Edit a Group's or Board's shared Markdown Canvas at the revision you \
                      read; pass `group` in a 1:1 Chat. `old_text`/`new_text` replace one exact \
                      match, or omit `old_text` to write the whole Canvas (empty clears). A \
                      stale revision answers a conflict: read again."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "group": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Target Group or Board in a 1:1 Chat; omit in a Group or Board."
                },
                "expected_revision": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "The revision you read; 0 writes the first Canvas."
                },
                "old_text": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Text that appears exactly once; omit to write the whole Canvas."
                },
                "new_text": {
                    "type": "string",
                    "description": "Its replacement, or the whole Canvas when `old_text` is absent; an empty string clears it."
                }
            },
            "required": ["expected_revision", "new_text"],
            "additionalProperties": false
        }),
    }
}

/// Returns the schemas of the record tools the loop answers itself.
pub(super) fn memory_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: REMEMBER.to_owned(),
            description:
                "Save a user-requested rule or durable objective fact (`note`) for future runs \
                 (conversation decides scope). Only write `rule` on explicit user request or \
                 correction; keep `note` factual—never self-authored SOPs or lessons. Use \
                 YYYY-MM-DD for dates; keep secrets in Vault."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["rule", "note"],
                        "description": "User-requested lasting rule (`rule`) or objective factual note (`note`, never an operational lesson or SOP)."
                    },
                    "text": {
                        "type": "string",
                        "maxLength": neha::memory::MAX_RULE_CHARS,
                        "description": "What to remember (keep each `note` concise and atomic, at most 600 characters)."
                    },
                    "replaces": {
                        "type": "array",
                        "items": {"type": "string", "format": "uuid"},
                        "description": "Entries this write replaces."
                    }
                },
                "required": ["kind", "text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: FORGET.to_owned(),
            description: "Forget memory entries by id or by exact text. The acting User clears \
                          their own rules, the notes the Bot wrote while acting for them, and, in \
                          a Group, a note another member's turn wrote. The owner clears any \
                          entry in scope. This changes nothing on the Computer and needs no \
                          approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ids": {
                        "type": "array",
                        "items": {"type": "string", "format": "uuid"},
                        "description": "The entries to forget."
                    },
                    "text": {
                        "type": "string",
                        "description": "The exact text of one entry to forget."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: LIST_MEMORIES.to_owned(),
            description:
                "List the memory entries that apply in this conversation, and the characters \
                          each kind uses of its limit. This changes nothing."
                    .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SEARCH_HISTORY.to_owned(),
            description: "Find earlier Messages in this conversation, including compacted ones. \
                          Every word in `query` must appear. Omit `query`, `thread`, and `author` \
                          to list a Group's Threads or a Chat's latest Messages. Follow with \
                          `read_history` for exact text. Read-only; no approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "maxLength": 256,
                        "description": "Words to find; every word must appear. Omit to list recent history."
                    },
                    "thread": {
                        "type": "string",
                        "format": "uuid",
                        "description": "In a Group, search only this Thread."
                    },
                    "author": {
                        "type": "string",
                        "enum": ["user", "bot"],
                        "description": "Only Messages written by a User or by a Bot."
                    },
                    "since": {
                        "type": "string",
                        "description": "Start of the range: RFC 3339 or YYYY-MM-DD."
                    },
                    "until": {
                        "type": "string",
                        "description": "End of the range: RFC 3339 or YYYY-MM-DD."
                    },
                    "before_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Return matches older than this Message cursor."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20,
                        "description": "How many matches; default 10."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: READ_HISTORY.to_owned(),
            description: "Read earlier Messages, including ones a summary replaced, or one tool \
                          call's original result from this Run. A Card shows only its title in \
                          history; this returns its full text. Window: `around_seq`, `after_seq`, \
                          or `before_seq` (none: latest); `call_id` for a pruned result. Read-only; \
                          no approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "around_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Read the Messages around this cursor."
                    },
                    "after_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Read Messages after this cursor, oldest first."
                    },
                    "before_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Read the newest Messages before this cursor, oldest first."
                    },
                    "thread": {
                        "type": "string",
                        "format": "uuid",
                        "description": "In a Group, read only this Thread."
                    },
                    "call_id": {
                        "type": "string",
                        "maxLength": 256,
                        "description": "The tool call whose original result to read."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Bytes to skip in a recorded result; default 0."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "How many Messages (1..=40, default 20), or how many bytes of a recorded result (1..=24576, default 16384)."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: GROUP_READ.to_owned(),
            description: "List a Group's recent Threads (including plain Threads without a \
                          Task), or read one Thread's Messages with `thread`. In a Group or Board \
                          omit `group`; in a 1:1 Chat pass `group` (from `list_my_groups`) or \
                          pass just `thread` to read its owning Group or Board. \
                          Read-only; no approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "group": {
                        "type": "string",
                        "format": "uuid",
                        "description": "Target Group or Board in a 1:1 Chat; omit in a Group or Board, or when `thread` alone names its container."
                    },
                    "thread": {
                        "type": "string",
                        "format": "uuid",
                        "description": "The Thread to read; omit to list the Group's recent Threads."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "How many Threads, or Messages with `thread`; default 20 or 50."
                    },
                    "before": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "List Threads, or read Messages, older than this Message cursor."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: GROUP_SEARCH.to_owned(),
            description: "Search a Group's history (Messages, File names, Canvas) and return \
                          matching snippets with thread ids and a Canvas hit. In a Group or Board \
                          omit `group`; in a 1:1 Chat pass `group` (from `list_my_groups`). \
                          Read-only; no approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "group": {
                        "type": "string",
                        "format": "uuid",
                        "description": "Target Group or Board in a 1:1 Chat; omit in a Group or Board."
                    },
                    "query": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 256,
                        "description": "Words to find; every word must appear."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 30,
                        "description": "How many matches; default 10."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: CANVAS_READ.to_owned(),
            description: "Read a Group's shared Markdown Canvas (goals, specs, links, notes). \
                          In a Group or Board omit `group`; in a 1:1 Chat pass `group` (from \
                          `list_my_groups`). Empty Canvas answers revision 0. Read-only; no \
                          approval."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "group": {
                        "type": "string",
                        "format": "uuid",
                        "description": "Target Group or Board in a 1:1 Chat; omit in a Group or Board."
                    }
                },
                "additionalProperties": false
            }),
        },
        canvas_edit_spec(),
        ToolSpec {
            name: LIBRARY_SEARCH.to_owned(),
            description: "Find Files and Pages in this Conversation or Board's Library by name \
                          or title, including reference Files. In a 1:1 Chat pass `group` from \
                          `list_my_groups` for another readable Group or Board. A shared Group \
                          or Board hides OwnerOnly/People Pages. Metadata only: `neha file get` \
                          or `neha page get`."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "group": {
                        "type": "string",
                        "format": "uuid",
                        "description": "Target Group or Board in a 1:1 Chat; omit for this Chat or current container."
                    },
                    "query": {
                        "type": "string",
                        "maxLength": 256,
                        "description": "Text to find in a File name or Page title; omit to list recent items."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["all", "file", "page"],
                        "description": "Files, Pages, or both; default all."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20,
                        "description": "How many items, newest first; default 10."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PING_USER.to_owned(),
            description: "Ask the acting User, or named Users here, to decide, advise, supply \
                          non-secret material, or review when you finish. Attach to the final \
                          Message instead of a free-text @mention; never include secrets or use \
                          for routine updates."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["decision", "advice", "material", "review"],
                        "description": "What you need from the User."
                    },
                    "reason": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_SUMMON_REASON_CHARS,
                        "description": "A short reason shown in the app, never in an OS notification."
                    },
                    "users": {
                        "type": "array",
                        "maxItems": MAX_SUMMON_TARGETS,
                        "items": {"type": "string", "format": "uuid"},
                        "description": "Users to summon in this Group or Board; omit for the acting User."
                    }
                },
                "required": ["kind", "reason"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PLAN.to_owned(),
            description: "Set this conversation's work progress: a flat list of steps, oldest \
                          first; it persists across Runs and is shown to the User. Each call \
                          replaces the list; empty clears it. Update a step's state when done \
                          and add an optional `note` with the result or clue. Clear it when \
                          switching topics."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "entries": {
                        "type": "array",
                        "description": "The whole progress list, oldest step first; an empty list clears it.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": {
                                    "type": "string",
                                    "description": "One line of work."
                                },
                                "state": {
                                    "type": "string",
                                    "enum": ["pending", "doing", "done"],
                                    "description": "Not started, being worked on, or finished."
                                },
                                "note": {
                                    "type": "string",
                                    "maxLength": neha::record::MAX_PLAN_NOTE_CHARS,
                                    "description": "Optional: this step's result evidence or current clue (at most 240 characters, one line); when finished or blocked, state the key facts such as PR number, test counts, conclusions, or blockers; never credentials."
                                }
                            },
                            "required": ["title", "state"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["entries"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Turns one raw `remember` call into what it asks for.
pub(super) fn remember(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: RememberArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let text = arguments.text.trim();
    if text.is_empty() {
        return Err("the remember tool needs text".to_owned());
    }
    Ok(MemoryCall::Remember {
        kind: arguments.kind,
        scope: arguments.scope,
        text: text.to_owned(),
        replaces: arguments.replaces,
    })
}

/// Turns one raw `forget` call into what it asks for.
pub(super) fn forget(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: ForgetArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let text = arguments
        .text
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    if arguments.ids.is_empty() && text.is_none() {
        return Err("the forget tool needs ids or text".to_owned());
    }
    Ok(MemoryCall::Forget {
        ids: arguments.ids,
        text,
    })
}

/// Turns one raw `list_memories` call into what it asks for.
pub(super) fn list(arguments: &str) -> Result<MemoryCall, String> {
    serde_json::from_str::<EmptyArguments>(arguments).map_err(|error| error.to_string())?;
    Ok(MemoryCall::List)
}

/// Turns one raw `search_history` call into what it asks for.
pub(super) fn search_history(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: SearchHistoryArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // The byte limit and NUL check judge the query as the Model wrote it:
    // trimming must not let an oversized query through.
    let terms = match &arguments.query {
        Some(query) => {
            if query.contains('\0') {
                return Err("a history search cannot contain NUL".to_owned());
            }
            if query.len() > MAX_HISTORY_QUERY_BYTES {
                return Err(format!(
                    "a history search looks for at most {MAX_HISTORY_QUERY_BYTES} bytes"
                ));
            }
            let query = query.trim();
            if query.is_empty() {
                Vec::new()
            } else {
                history_terms(query)?
            }
        }
        None => Vec::new(),
    };
    let since = arguments
        .since
        .as_deref()
        .map(|since| parse_history_bound(since, false, "since"))
        .transpose()?;
    let until = arguments
        .until
        .as_deref()
        .map(|until| parse_history_bound(until, true, "until"))
        .transpose()?;
    if let (Some(since), Some(until)) = (since, until)
        && until < since
    {
        return Err("the time range ends before it starts".to_owned());
    }
    let before_seq = arguments
        .before_seq
        .map(|seq| history_cursor(seq, "before_seq"))
        .transpose()?;
    let limit = arguments.limit.unwrap_or(10);
    if !(1..=20).contains(&limit) {
        return Err("search_history returns 1 to 20 matches".to_owned());
    }

    Ok(MemoryCall::SearchHistory(SearchHistoryCall {
        terms,
        thread: arguments.thread,
        author: arguments.author,
        since,
        until,
        before_seq,
        limit,
    }))
}

/// Splits one `search_history` query into the words every match must hold.
fn history_terms(query: &str) -> Result<Vec<String>, String> {
    // The count uses the fold the search uses, so two forms of one word spend
    // one slot rather than passing the limit on a case variant.
    let mut folded: Vec<String> = Vec::new();
    let mut terms: Vec<String> = Vec::new();
    for word in query.split_whitespace() {
        let key = neha::search::fold_search_text(word);
        if folded.contains(&key) {
            continue;
        }
        folded.push(key);
        terms.push(word.to_owned());
    }
    if folded.len() > MAX_HISTORY_TERMS {
        return Err(format!(
            "a history search matches at most {MAX_HISTORY_TERMS} words"
        ));
    }

    Ok(terms)
}

/// Parses one history time bound, naming the field in the refusal.
fn parse_history_bound(text: &str, end: bool, field: &str) -> Result<Timestamp, String> {
    Timestamp::parse_history_bound(text, end)
        .ok_or_else(|| format!("{field} must be an RFC 3339 time or a YYYY-MM-DD date"))
}

/// Parses one positive Message cursor, naming the field in the refusal.
fn history_cursor(value: i64, field: &str) -> Result<Seq, String> {
    if value < 1 {
        return Err(format!("{field} must be at least 1"));
    }

    Seq::from_i64(value).ok_or_else(|| format!("{field} is outside the record's range"))
}

/// Turns one raw `read_history` call into what it asks for.
pub(super) fn read_history(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: ReadHistoryArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let window = arguments.around_seq.is_some()
        || arguments.after_seq.is_some()
        || arguments.before_seq.is_some()
        || arguments.thread.is_some();
    let Some(call) = arguments.call_id else {
        if arguments.offset.is_some() {
            return Err("offset applies only to a recorded tool result".to_owned());
        }
        if arguments.around_seq.is_some()
            && (arguments.after_seq.is_some() || arguments.before_seq.is_some())
        {
            return Err("around_seq cannot be combined with after_seq or before_seq".to_owned());
        }
        let around_seq = arguments
            .around_seq
            .map(|seq| history_cursor(seq, "around_seq"))
            .transpose()?;
        let after_seq = arguments
            .after_seq
            .map(|seq| history_cursor(seq, "after_seq"))
            .transpose()?;
        let before_seq = arguments
            .before_seq
            .map(|seq| history_cursor(seq, "before_seq"))
            .transpose()?;
        if let (Some(after), Some(before)) = (after_seq, before_seq)
            && after >= before
        {
            return Err("after_seq must be older than before_seq".to_owned());
        }
        let limit = arguments.limit.unwrap_or(DEFAULT_HISTORY_MESSAGES);
        if !(1..=MAX_HISTORY_MESSAGES).contains(&limit) {
            return Err(format!(
                "read_history reads 1 to {MAX_HISTORY_MESSAGES} Messages"
            ));
        }

        return Ok(MemoryCall::ReadHistory(ReadHistoryCall::Window {
            around_seq,
            after_seq,
            before_seq,
            thread: arguments.thread,
            limit,
        }));
    };
    if call.contains('\0') {
        return Err("a call_id cannot contain NUL".to_owned());
    }
    if call.len() > MAX_HISTORY_CALL_ID_BYTES {
        return Err(format!(
            "a call_id is at most {MAX_HISTORY_CALL_ID_BYTES} bytes"
        ));
    }
    let call = call.trim().to_owned();
    if call.is_empty() {
        return Err("read_history needs a non-empty call_id".to_owned());
    }
    if window {
        return Err(
            "read_history reads either a recorded tool result or Messages, not both".to_owned(),
        );
    }
    let limit = arguments.limit.unwrap_or(DEFAULT_HISTORY_RESULT_BYTES);
    if !(1..=MAX_HISTORY_RESULT_BYTES).contains(&limit) {
        return Err(format!(
            "read_history reads 1 to {MAX_HISTORY_RESULT_BYTES} bytes of a result"
        ));
    }

    Ok(MemoryCall::ReadHistory(ReadHistoryCall::Result {
        call,
        offset: arguments.offset.unwrap_or(0),
        limit,
    }))
}

/// Turns one raw `group_read` call into what it asks for.
pub(super) fn group_read(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: GroupReadArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let before = arguments
        .before
        .map(|seq| history_cursor(seq, "before"))
        .transpose()?;
    let (default, max) = match arguments.thread {
        Some(_) => (DEFAULT_GROUP_MESSAGES, MAX_GROUP_MESSAGES),
        None => (DEFAULT_GROUP_THREADS, MAX_GROUP_THREADS),
    };
    let limit = arguments.limit.unwrap_or(default);
    if !(1..=max).contains(&limit) {
        let noun = if arguments.thread.is_some() {
            "Messages"
        } else {
            "Threads"
        };
        return Err(format!("group_read reads 1 to {max} {noun}"));
    }

    Ok(MemoryCall::GroupRead(GroupReadCall {
        group: arguments.group,
        thread: arguments.thread,
        limit,
        before,
    }))
}

/// Turns one raw `group_search` call into what it asks for.
pub(super) fn group_search(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: GroupSearchArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // The byte limit and NUL check judge the query as the Model wrote it:
    // trimming must not let an oversized query through.
    if arguments.query.contains('\0') {
        return Err("a Group search cannot contain NUL".to_owned());
    }
    if arguments.query.len() > MAX_HISTORY_QUERY_BYTES {
        return Err(format!(
            "a Group search looks for at most {MAX_HISTORY_QUERY_BYTES} bytes"
        ));
    }
    let query = arguments.query.trim();
    if query.is_empty() {
        return Err("group_search needs a query".to_owned());
    }
    let terms = history_terms(query)?;
    let limit = arguments.limit.unwrap_or(DEFAULT_GROUP_MATCHES);
    if !(1..=MAX_GROUP_MATCHES).contains(&limit) {
        return Err(format!(
            "group_search returns 1 to {MAX_GROUP_MATCHES} matches"
        ));
    }

    Ok(MemoryCall::GroupSearch(GroupSearchCall {
        group: arguments.group,
        terms,
        limit,
    }))
}

/// Turns one raw `library_search` call into what it asks for.
pub(super) fn library_search(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: LibrarySearchArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // The byte limit and NUL check judge the query as the Model wrote it:
    // trimming must not let an oversized query through.
    let query = match &arguments.query {
        Some(query) => {
            if query.contains('\0') {
                return Err("a library search cannot contain NUL".to_owned());
            }
            if query.len() > MAX_HISTORY_QUERY_BYTES {
                return Err(format!(
                    "a library search looks for at most {MAX_HISTORY_QUERY_BYTES} bytes"
                ));
            }
            query.trim().to_owned()
        }
        None => String::new(),
    };
    let limit = arguments.limit.unwrap_or(DEFAULT_LIBRARY_RESULTS);
    if !(1..=MAX_LIBRARY_RESULTS).contains(&limit) {
        return Err(format!(
            "library_search returns 1 to {MAX_LIBRARY_RESULTS} items"
        ));
    }

    Ok(MemoryCall::LibrarySearch(LibrarySearchCall {
        group: arguments.group,
        query,
        kind: arguments.kind.unwrap_or(LibraryKind::All),
        limit,
    }))
}

/// Turns one raw `canvas_edit` call into what it asks for.
pub(super) fn canvas_edit(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: CanvasEditArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    // The old text is matched byte for byte, so an empty one could never name
    // one occurrence; the call must omit it to write the whole Canvas.
    if arguments.old_text.as_deref() == Some("") {
        return Err(
            "canvas_edit needs non-empty old_text; omit it to write the whole Canvas".to_owned(),
        );
    }
    if arguments.new_text.contains('\0') {
        return Err("canvas_edit refuses new_text that contains NUL".to_owned());
    }
    if arguments.new_text.len() > MAX_GROUP_CANVAS_BYTES {
        return Err(format!(
            "canvas_edit accepts new_text of at most {MAX_GROUP_CANVAS_BYTES} bytes"
        ));
    }

    Ok(MemoryCall::CanvasEdit(CanvasEditCall {
        group: arguments.group,
        expected_revision: arguments.expected_revision,
        old_text: arguments.old_text,
        new_text: arguments.new_text,
    }))
}

/// Turns one raw `canvas_read` call into what it asks for.
pub(super) fn canvas_read(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: CanvasReadArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    Ok(MemoryCall::CanvasRead {
        group: arguments.group,
    })
}

/// Turns one raw `plan` call into the whole list it writes.
pub(super) fn plan(arguments: &str) -> Result<PlanCall, String> {
    Ok(PlanCall {
        entries: neha::tool::parse_plan_arguments(arguments)?,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RememberArguments {
    kind: MemoryKind,
    /// The scope a recorded call names; omitted, the conversation decides.
    #[serde(default)]
    scope: Option<MemoryScope>,
    text: String,
    #[serde(default)]
    replaces: Vec<Id>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForgetArguments {
    #[serde(default)]
    ids: Vec<Id>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchHistoryArguments {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    thread: Option<Id>,
    #[serde(default)]
    author: Option<HistoryAuthor>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    before_seq: Option<i64>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadHistoryArguments {
    #[serde(default)]
    around_seq: Option<i64>,
    #[serde(default)]
    after_seq: Option<i64>,
    #[serde(default)]
    before_seq: Option<i64>,
    #[serde(default)]
    thread: Option<Id>,
    #[serde(default)]
    call_id: Option<String>,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupReadArguments {
    #[serde(default)]
    group: Option<Id>,
    #[serde(default)]
    thread: Option<Id>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    before: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupSearchArguments {
    #[serde(default)]
    group: Option<Id>,
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LibrarySearchArguments {
    #[serde(default)]
    group: Option<Id>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    kind: Option<LibraryKind>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CanvasEditArguments {
    #[serde(default)]
    group: Option<Id>,
    expected_revision: u64,
    #[serde(default)]
    old_text: Option<String>,
    new_text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CanvasReadArguments {
    #[serde(default)]
    group: Option<Id>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PingUserArguments {
    kind: SummonKind,
    reason: String,
    #[serde(default)]
    users: Vec<Id>,
}

/// Turns one raw `ping_user` call into what it asks for.
pub(super) fn ping_user(arguments: &str) -> Result<MemoryCall, String> {
    let arguments: PingUserArguments =
        serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let reason = arguments.reason.trim().to_owned();
    validate_summon_reason(&reason).map_err(|error| error.to_string())?;
    if arguments.users.len() > MAX_SUMMON_TARGETS {
        return Err(format!(
            "ping_user names at most {MAX_SUMMON_TARGETS} Users"
        ));
    }
    let mut users = Vec::with_capacity(arguments.users.len());
    for user in arguments.users {
        if !users.contains(&user) {
            users.push(user);
        }
    }
    Ok(MemoryCall::PingUser {
        kind: arguments.kind,
        reason,
        users,
    })
}

#[cfg(test)]
mod library_tests {
    use neha::id::Id;
    use serde_json::json;

    use super::{
        AUTOMATION_CREATE, AUTOMATION_UPDATE, AutomationCall, Call, DEFAULT_LIBRARY_RESULTS,
        LIBRARY_SEARCH, LibraryKind, LibrarySearchCall, MAX_HISTORY_QUERY_BYTES,
        MAX_LIBRARY_RESULTS, MemoryCall, NAMES, RECORD_NAMES, SpaceCall, is_memory, parse, specs,
    };

    /// Parses a library search that must be accepted, and keeps its call.
    fn library_call(arguments: serde_json::Value) -> LibrarySearchCall {
        let Call::Memory(MemoryCall::LibrarySearch(call)) =
            parse(LIBRARY_SEARCH, &arguments.to_string()).expect("a library search call")
        else {
            panic!("a library search call is a memory read");
        };

        call
    }

    #[test]
    fn library_search_is_declared_strict_and_runs_as_a_record_call() {
        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == LIBRARY_SEARCH)
            .expect("library_search has a schema");
        let parameters = &spec.parameters;
        assert_eq!(
            parameters["additionalProperties"], false,
            "library_search refuses a field it does not declare"
        );
        assert_eq!(
            parameters["properties"]["kind"]["enum"],
            json!(["all", "file", "page"])
        );
        assert_eq!(parameters["properties"]["limit"]["minimum"], 1);
        assert_eq!(
            parameters["properties"]["limit"]["maximum"],
            MAX_LIBRARY_RESULTS
        );
        assert_eq!(
            parameters["properties"]["query"]["maxLength"],
            MAX_HISTORY_QUERY_BYTES
        );
        assert!(
            parameters.get("required").is_none(),
            "every argument is optional"
        );
        // The tool carries its own usage guidance, so no prompt has to: it
        // reads names and titles only and hands content reading to the
        // Computer.
        assert!(
            spec.description.contains("Metadata only"),
            "{}",
            spec.description
        );
        assert!(
            spec.description
                .contains("this Conversation or Board's Library")
                && spec.description.contains("reference Files"),
            "the description names the current container's Library: {}",
            spec.description
        );
        assert!(
            spec.description.contains("shared Group or Board")
                && spec.description.contains("OwnerOnly/People"),
            "the description states the shared-container Page boundary: {}",
            spec.description
        );
        assert!(spec.description.contains("`neha file get`"));
        assert!(spec.description.contains("`neha page get`"));
        assert!(
            NAMES.contains(&LIBRARY_SEARCH),
            "library_search is a built-in tool"
        );
        assert!(
            RECORD_NAMES.contains(&LIBRARY_SEARCH),
            "library_search runs as a Record call"
        );
        assert!(is_memory(LIBRARY_SEARCH));
    }

    #[test]
    fn a_library_search_defaults_and_keeps_its_filters() {
        assert_eq!(
            library_call(json!({})),
            LibrarySearchCall {
                group: None,
                query: String::new(),
                kind: LibraryKind::All,
                limit: DEFAULT_LIBRARY_RESULTS,
            }
        );
        assert_eq!(
            library_call(json!({"query": "  Q3\tReport  ", "kind": "page", "limit": 3})),
            LibrarySearchCall {
                group: None,
                query: "Q3\tReport".to_owned(),
                kind: LibraryKind::Page,
                limit: 3,
            }
        );
        assert_eq!(
            library_call(json!({"query": "   "})).query,
            "",
            "a blank query lists the recent items"
        );
        assert_eq!(
            library_call(json!({"kind": "file"})).kind,
            LibraryKind::File
        );
        assert_eq!(
            library_call(json!({"query": "x".repeat(MAX_HISTORY_QUERY_BYTES)}))
                .query
                .len(),
            MAX_HISTORY_QUERY_BYTES,
            "a query at the bound is accepted"
        );
    }

    #[test]
    fn a_library_search_refuses_what_it_does_not_declare() {
        for arguments in [
            json!({"limit": 0}),
            json!({"limit": MAX_LIBRARY_RESULTS + 1}),
            json!({"limit": -1}),
            json!({"limit": 2.5}),
            json!({"limit": "10"}),
            json!({"kind": "pages"}),
            json!({"kind": "ALL"}),
            json!({"query": 7}),
            json!({"chat": "a chat"}),
            json!({"before_seq": 5}),
            json!({"query": format!("before{}after", '\0')}),
            json!({"query": "x".repeat(MAX_HISTORY_QUERY_BYTES + 1)}),
        ] {
            assert!(
                parse(LIBRARY_SEARCH, &arguments.to_string()).is_err(),
                "{arguments}"
            );
        }
        for arguments in ["not json", "null", "", "{"] {
            assert!(parse(LIBRARY_SEARCH, arguments).is_err(), "{arguments}");
        }
    }

    #[test]
    fn an_automation_workdays_trigger_parses_and_is_advertised() {
        let when = serde_json::json!({
            "kind": "schedule",
            "workdays": {"calendar": "CN", "time": "07:30"},
        });
        let create = serde_json::json!({
            "name": "workday reminder",
            "when": when,
            "prompt": "Plan the lessons.",
        })
        .to_string();
        let Call::Space(SpaceCall::Automation(AutomationCall::Create {
            when: neha::record::AutomationTrigger::Schedule(schedule),
            ..
        })) = parse(AUTOMATION_CREATE, &create).unwrap()
        else {
            panic!("an Automation create call");
        };
        assert_eq!(
            schedule.workdays,
            Some(neha::record::AutomationWorkdays {
                calendar: "CN".to_owned(),
                time: "07:30".to_owned(),
            })
        );

        let work = Id::new();
        let update = serde_json::json!({"work": work, "trigger": when}).to_string();
        let Call::Space(SpaceCall::Automation(AutomationCall::Update(change))) =
            parse(AUTOMATION_UPDATE, &update).unwrap()
        else {
            panic!("an Automation update call");
        };
        assert_eq!(
            change.trigger,
            Some(neha::record::AutomationTrigger::Schedule(
                neha::record::AutomationSchedule {
                    workdays: Some(neha::record::AutomationWorkdays {
                        calendar: "CN".to_owned(),
                        time: "07:30".to_owned(),
                    }),
                    ..neha::record::AutomationSchedule::default()
                }
            ))
        );

        for bad in [
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "XX", "time": "07:30"}}),
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "CN", "time": "7:30"}}),
            serde_json::json!({"kind": "schedule", "workdays": {"calendar": "CN", "time": "07:30"}, "daily": {"time": "07:30"}}),
        ] {
            let create = serde_json::json!({"name": "bad", "when": bad, "prompt": "x"}).to_string();
            assert!(parse(AUTOMATION_CREATE, &create).is_err(), "{bad}");
        }

        let specs = super::automation_specs();
        let create = specs
            .iter()
            .find(|spec| spec.name == AUTOMATION_CREATE)
            .expect("the automation_create schema");
        assert!(
            create.description.contains("space_paused: true"),
            "the create description tells the Bot to relay a paused Space: {}",
            create.description
        );
        assert!(
            create.description.len() < 500,
            "the create description stays short: {}",
            create.description.len()
        );
        let workdays =
            &create.parameters["properties"]["when"]["oneOf"][0]["properties"]["workdays"];
        assert_eq!(workdays["properties"]["calendar"]["const"], "CN");
        assert_eq!(
            workdays["properties"]["time"]["pattern"],
            "^(?:[01][0-9]|2[0-3]):[0-5][0-9]$"
        );
        let update = specs
            .iter()
            .find(|spec| spec.name == AUTOMATION_UPDATE)
            .expect("the automation_update schema");
        assert_eq!(
            update.parameters["properties"]["trigger"]["oneOf"][0]["properties"]["workdays"]["properties"]
                ["calendar"]["const"],
            "CN"
        );
    }

    #[test]
    fn ping_user_is_strict_bounded_and_not_offered_to_subagents() {
        use neha::record::SummonKind;
        use neha::tool::PING_USER;

        let spec = specs()
            .into_iter()
            .find(|spec| spec.name == PING_USER)
            .expect("the ping_user schema");
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert!(
            !super::super::offered_to_subagent(PING_USER),
            "a Subagent cannot summon Users"
        );
        let user = Id::new();
        let call = parse(
            PING_USER,
            &json!({
                "kind": "decision",
                "reason": "  Pick a window  ",
                "users": [user, user],
            })
            .to_string(),
        )
        .expect("a valid ping_user call");
        assert_eq!(
            call,
            Call::Memory(MemoryCall::PingUser {
                kind: SummonKind::Decision,
                reason: "Pick a window".to_owned(),
                users: vec![user],
            })
        );
        for bad in [
            json!({"kind": "advice", "reason": "x".repeat(81)}),
            json!({"kind": "advice", "reason": "bad\nreason"}),
            json!({"kind": "advice", "reason": "   "}),
            json!({"kind": "advice", "reason": "ok", "extra": true}),
            json!({"kind": "unknown", "reason": "ok"}),
        ] {
            assert!(parse(PING_USER, &bad.to_string()).is_err(), "{bad}");
        }
        let too_many: Vec<Id> = (0..65).map(|_| Id::new()).collect();
        assert!(
            parse(
                PING_USER,
                &json!({"kind": "advice", "reason": "ok", "users": too_many}).to_string()
            )
            .is_err()
        );
    }
}
