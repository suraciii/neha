//! The Search command: bounded, permission-filtered matches across the
//! record's Messages, Files, Pages, Bots, and Groups.
//!
//! Search is a pure projection read. It never writes, and every result is
//! filtered by the same conversation and Bot access rules as the views the
//! caller reads directly.

use std::collections::HashSet;

use neha::id::Id;
use neha::record::Author;
use neha::surface::{
    PageView, Search, SearchCursor, SearchGroup, SearchKind, SearchResult, SearchResults,
    SearchSeqCursor, SearchTimeCursor,
};

use crate::error::ApiError;
use neha_record::state::{BotView, State, StateAccess};

use super::{ChatsEnv, Outcome, store_error};
use crate::identity::Account;

/// The newest matches one kind's group carries.
const SEARCH_RECENT_MATCHES: usize = 20;
/// The matches one kind's group carries when the caller widens to older ones.
const SEARCH_WIDENED_MATCHES: usize = 100;
/// The matching Pages one keyset batch loads before the Page ACL and fold
/// decide whether another batch is needed.
const SEARCH_PAGE_BATCH: usize = 500;
/// The longest words a search looks for.
const MAX_SEARCH_QUERY_BYTES: usize = 256;
/// How much of a Message a snippet shows, around the words that matched.
const SEARCH_SNIPPET_CHARS: usize = 160;
/// How much of a Message a snippet keeps before the words that matched.
const SEARCH_SNIPPET_LEAD_CHARS: usize = 40;

/// Searches the record the caller can read.
///
/// The answer holds each kind's newest matches, and a kind that matched
/// nothing has no group. `older` widens every group to older matches; the
/// answer never grows past the widened page, so one command cannot return an
/// unbounded record.
pub(super) async fn search(
    context: &ChatsEnv<'_>,
    viewer: Id,
    arguments: &Search,
) -> Result<SearchResults, ApiError> {
    let query = arguments.query.trim();
    if query.is_empty() {
        return Err(ApiError::invalid_argument(
            "a search needs words to look for",
        ));
    }
    if query.contains('\0') {
        return Err(ApiError::invalid_argument("a search cannot contain NUL"));
    }
    if query.len() > MAX_SEARCH_QUERY_BYTES {
        return Err(ApiError::invalid_argument(format!(
            "a search looks for at most {MAX_SEARCH_QUERY_BYTES} bytes"
        )));
    }
    if let (Some(since), Some(until)) = (arguments.since, arguments.until)
        && until < since
    {
        return Err(ApiError::invalid_argument(
            "a search's time range ends before it starts",
        ));
    }
    let needle = neha::search::fold_search_text(query);
    let limit = if arguments.older {
        SEARCH_WIDENED_MATCHES
    } else {
        SEARCH_RECENT_MATCHES
    };
    let in_range = |at: neha::time::Timestamp| {
        arguments.since.is_none_or(|since| at >= since)
            && arguments.until.is_none_or(|until| at <= until)
    };
    let (readable_chats, initial_scoped_bot) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut chats = state
            .chats
            .values()
            .map(|chat| chat.id)
            .chain(state.groups.values().map(|group| group.id))
            .chain(state.boards.keys().copied())
            .filter(|chat| readable_chat(&state, viewer, arguments, *chat))
            .collect::<Vec<_>>();
        chats.sort_unstable();
        chats.dedup();
        let scoped_bot = arguments
            .bot
            .map(|bot| state.can_use_bot(bot, viewer).map(|bot| bot.id));
        (chats, scoped_bot)
    };
    let cursor = arguments.before.as_ref();
    let message_before = cursor
        .and_then(|cursor| cursor.message)
        .map(|position| (position.seq, position.id));
    let file_before = cursor
        .and_then(|cursor| cursor.file)
        .map(|position| (position.seq, position.id));
    let page_after = cursor
        .and_then(|cursor| cursor.page)
        .map(|position| (position.at, position.id));
    let candidate_limit = limit + 1;
    let raw_messages = context
        .core
        .store
        .reader()
        .search_messages_before(
            &needle,
            &readable_chats,
            arguments.file,
            arguments.since,
            arguments.until,
            message_before,
            candidate_limit,
        )
        .await
        .map_err(store_error)?;
    let raw_files = context
        .core
        .store
        .reader()
        .search_files_before(
            &needle,
            &readable_chats,
            arguments.since,
            arguments.until,
            file_before,
            candidate_limit,
        )
        .await
        .map_err(store_error)?;
    // The archived mark belongs to the Thread that holds each Message or File.
    // One batched Thread read covers every candidate Thread in the answer.
    let mut thread_ids: Vec<Id> = raw_messages
        .iter()
        .map(|message| message.thread_id.unwrap_or(message.id))
        .chain(raw_files.iter().filter_map(|matched| {
            matched
                .carrier
                .as_ref()
                .map(|carrier| carrier.thread_id.unwrap_or(carrier.id))
        }))
        .collect();
    thread_ids.sort_unstable();
    thread_ids.dedup();
    let archived_threads: HashSet<(Id, Id)> = if thread_ids.is_empty() {
        HashSet::new()
    } else {
        context
            .core
            .store
            .reader()
            .threads_by_ids(&thread_ids)
            .await
            .map_err(store_error)?
            .into_iter()
            .filter(|snapshot| snapshot.thread.archived_at.is_some())
            .map(|snapshot| (snapshot.thread.chat, snapshot.thread.id))
            .collect()
    };
    // A Page is matched by its title alone. Its access is independent of the
    // Conversation it came from, so the Page group never reads the Chat
    // list: a Space-shared or archived Page stays searchable after a reader
    // loses, or never had, access to its source Chat. A File narrowing holds
    // Messages and Files alone, so it names no Page.
    //
    // The store returns matching Pages in keyset batches, newest first. The
    // Page ACL and the shared fold decide what the caller may see, so the
    // loop keeps reading older batches until it has `limit + 1` visible
    // matches or the matching Pages run out: unreadable Pages cannot starve
    // an older readable Page, and `more` is derived only from visible rows.
    let mut matched_pages: Vec<PageView> = Vec::new();
    if !arguments.file && initial_scoped_bot != Some(None) {
        let mut after = page_after;
        loop {
            let batch = context
                .core
                .store
                .reader()
                .search_pages_after(
                    &needle,
                    arguments.chat,
                    initial_scoped_bot.flatten(),
                    arguments.since,
                    arguments.until,
                    after,
                    SEARCH_PAGE_BATCH,
                )
                .await
                .map_err(store_error)?;
            if batch.is_empty() {
                break;
            }
            let exhausted = batch.len() < SEARCH_PAGE_BATCH;
            let last = batch
                .last()
                .map(|page| (page.updated, page.id))
                .expect("a non-empty Page batch has a last row");
            let complete = {
                let state = context
                    .core
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                let scoped_bot = arguments
                    .bot
                    .map(|bot| state.can_use_bot(bot, viewer).map(|bot| bot.id));
                let mut complete = false;
                for page in batch {
                    let scope_matches = match scoped_bot {
                        Some(Some(scope)) => scope == page.bot,
                        Some(None) => false,
                        None => true,
                    };
                    // The store matches on its own collation; the shared fold
                    // is the one rule that decides whether the words really
                    // match.
                    let matches_fold =
                        neha::search::fold_search_text(&page.title).contains(&needle);
                    if !in_range(page.updated)
                        || arguments.chat.is_some_and(|named| named != page.chat)
                        || !scope_matches
                        || !state.can_read_page(&page.access, page.owner, page.chat, viewer)
                        || !matches_fold
                    {
                        continue;
                    }
                    matched_pages.push(page);
                    if matched_pages.len() > limit {
                        complete = true;
                        break;
                    }
                }
                complete
            };
            if complete || exhausted {
                break;
            }
            after = Some(last);
        }
        matched_pages.sort_by(|left, right| {
            right
                .updated
                .cmp(&left.updated)
                .then_with(|| left.id.cmp(&right.id))
        });
    }
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    // Bot results keep the current usable-Bot scope. Chat content uses the
    // caller's owned Chat instead, so a retained Chat stays searchable after
    // revocation.
    let scoped_bot = arguments
        .bot
        .map(|bot| state.can_use_bot(bot, viewer).map(|bot| bot.id));
    let mut groups = Vec::new();
    let mut next = SearchCursor::default();

    let (messages, messages_more, message_cursor) =
        matches_newest_first(raw_messages.iter(), limit, |message| {
            if !readable_chat(&state, viewer, arguments, message.chat)
                || (arguments.file && message.file.is_none())
                || !in_range(message.at)
            {
                return None;
            }
            let searchable = neha_record::state::chats::searchable_message_text(message);
            let snippet = search_snippet(&searchable, &needle)?;
            Some((
                SearchResult {
                    id: message.id,
                    place: Some(message.chat),
                    message: Some(message.id),
                    title: None,
                    snippet: Some(snippet),
                    author: Some(message.author),
                    acting: message.acting,
                    at: Some(message.at),
                    archived: archived_threads
                        .contains(&(message.chat, message.thread_id.unwrap_or(message.id)))
                        .then_some(true),
                },
                SearchSeqCursor {
                    seq: message.seq,
                    id: message.id,
                },
            ))
        });
    next.message = message_cursor;
    if !messages.is_empty() {
        groups.push(SearchGroup {
            kind: SearchKind::Message,
            results: messages,
            more: messages_more,
        });
    }

    let (files, files_more, file_cursor) =
        matches_newest_first(raw_files.iter(), limit, |matched| {
            let file = &matched.file;
            if !readable_chat(&state, viewer, arguments, file.chat) || !in_range(file.at) {
                return None;
            }
            // Messages and Files are immutable and disappear only with their
            // Conversation, so the Hot Conversation check above is also the
            // deletion recheck for both this File and its carrier.
            // A File opens at the first Message that carried it; an upload that
            // never became a Message opens nothing, and names no place inside it.
            let carrier = matched.carrier.as_ref();
            Some((
                SearchResult {
                    id: file.id,
                    place: Some(file.chat),
                    message: carrier.map(|message| message.id),
                    title: Some(file.name.clone()),
                    snippet: carrier.and_then(|message| {
                        let searchable =
                            neha_record::state::chats::searchable_message_text(message);
                        search_preview(&searchable)
                    }),
                    author: Some(file.author),
                    acting: file.acting,
                    at: Some(file.at),
                    archived: carrier.and_then(|message| {
                        archived_threads
                            .contains(&(file.chat, message.thread_id.unwrap_or(message.id)))
                            .then_some(true)
                    }),
                },
                SearchSeqCursor {
                    seq: file.seq,
                    id: file.id,
                },
            ))
        });
    next.file = file_cursor;
    if !files.is_empty() {
        groups.push(SearchGroup {
            kind: SearchKind::File,
            results: files,
            more: files_more,
        });
    }

    // A Bot narrowing keeps the Pages that Bot authored, which is the set
    // its Library lists for the caller, rather than the caller's Chat with
    // it: a Page's audience never follows its source Chat.
    if !arguments.file {
        let more = matched_pages.len() > limit;
        matched_pages.truncate(limit);
        next.page = matched_pages.last().map(|page| SearchTimeCursor {
            at: page.updated,
            id: page.id,
        });
        if !matched_pages.is_empty() {
            let results = matched_pages
                .into_iter()
                .map(|page| SearchResult {
                    id: page.id,
                    place: Some(page.chat),
                    message: None,
                    title: Some(page.title.clone()),
                    snippet: None,
                    author: Some(Author::Bot(page.bot)),
                    acting: None,
                    at: Some(page.updated),
                    archived: None,
                })
                .collect();
            groups.push(SearchGroup {
                kind: SearchKind::Page,
                results,
                more,
            });
        }
    }

    // A Chat scope holds that Chat's record, and a File narrowing holds
    // Messages and Files, so neither names a Bot.
    if arguments.chat.is_none() && !arguments.file {
        let mut matched: Vec<&BotView> = state
            .bots
            .values()
            .filter(|bot| bot.access.allows(bot.owner, viewer))
            .filter(|bot| match scoped_bot {
                Some(Some(scope)) => scope == bot.id,
                Some(None) => false,
                None => true,
            })
            .filter(|bot| in_range(bot.created))
            .filter(|bot| older_than(cursor.and_then(|cursor| cursor.bot), bot.created, bot.id))
            .filter(|bot| neha::search::fold_search_text(&bot.name).contains(&needle))
            .collect();
        // The newest Bot comes first; its identifier breaks a tie, so the
        // order never depends on how the state stores its map.
        matched.sort_by(|left, right| {
            right
                .created
                .cmp(&left.created)
                .then_with(|| left.id.cmp(&right.id))
        });
        let more = matched.len() > limit;
        matched.truncate(limit);
        next.bot = matched.last().map(|bot| SearchTimeCursor {
            at: bot.created,
            id: bot.id,
        });
        if !matched.is_empty() {
            let results = matched
                .into_iter()
                .map(|bot| SearchResult {
                    id: bot.id,
                    place: state.chat_with(bot.id, viewer).map(|chat| chat.id),
                    message: None,
                    title: Some(bot.name.clone()),
                    snippet: None,
                    author: None,
                    acting: None,
                    at: Some(bot.created),
                    archived: None,
                })
                .collect();
            groups.push(SearchGroup {
                kind: SearchKind::Bot,
                results,
                more,
            });
        }
    }

    if arguments.chat.is_none() && !arguments.file && scoped_bot.is_none() {
        let mut matched = state
            .groups
            .values()
            .filter(|group| state.reads_group(group.id, viewer).is_some())
            .filter(|group| {
                older_than(
                    cursor.and_then(|cursor| cursor.group),
                    group.created,
                    group.id,
                )
            })
            .filter(|group| neha::search::fold_search_text(&group.name).contains(&needle))
            .cloned()
            .collect::<Vec<_>>();
        matched.sort_by(|left, right| {
            right
                .created
                .cmp(&left.created)
                .then_with(|| left.id.cmp(&right.id))
        });
        let more = matched.len() > limit;
        matched.truncate(limit);
        next.group = matched.last().map(|group| SearchTimeCursor {
            at: group.created,
            id: group.id,
        });
        if !matched.is_empty() {
            let results = matched
                .into_iter()
                .map(|group| SearchResult {
                    id: group.id,
                    place: Some(group.id),
                    message: None,
                    title: Some(group.name),
                    snippet: None,
                    author: None,
                    acting: None,
                    at: Some(group.created),
                    archived: None,
                })
                .collect();
            groups.push(SearchGroup {
                kind: SearchKind::Group,
                results,
                more,
            });
        }
    }

    if !arguments.file && scoped_bot.is_none() {
        let mut matches = Vec::new();
        for id in state.boards.keys() {
            if arguments.chat.is_some_and(|chat| chat != *id) {
                continue;
            }
            let Some(board) = state.reads_board(*id, viewer) else {
                continue;
            };
            if in_range(board.created)
                && older_than(cursor.and_then(|cursor| cursor.board), board.created, *id)
                && neha::search::fold_search_text(&board.name).contains(&needle)
            {
                matches.push(SearchResult {
                    id: *id,
                    place: Some(*id),
                    message: None,
                    title: Some(board.name.clone()),
                    snippet: None,
                    author: None,
                    acting: None,
                    at: Some(board.created),
                    archived: None,
                });
            }
            if let Some(canvas) = &board.canvas
                && in_range(canvas.updated_at)
                && older_than(
                    cursor.and_then(|cursor| cursor.board),
                    canvas.updated_at,
                    *id,
                )
                && let Some(snippet) = search_snippet(&canvas.content, &needle)
            {
                matches.push(SearchResult {
                    id: *id,
                    place: Some(*id),
                    message: None,
                    title: Some(board.name.clone()),
                    snippet: Some(snippet),
                    author: Some(canvas.updated_by),
                    acting: None,
                    at: Some(canvas.updated_at),
                    archived: None,
                });
            }
        }
        if !matches.is_empty() {
            matches.sort_by_key(|row| (std::cmp::Reverse(row.at), row.id));
            let more = matches.len() > limit;
            matches.truncate(limit);
            next.board = matches
                .last()
                .and_then(|row| row.at.map(|at| SearchTimeCursor { at, id: row.id }));
            groups.push(SearchGroup {
                kind: SearchKind::Board,
                results: matches,
                more,
            });
        }
    }

    // A Group's Canvas is part of its record: a reader finds the words in the
    // live document too. A File narrowing names Messages and Files alone, and
    // a Bot narrowing names that Bot, so neither reads a Canvas.
    if !arguments.file && scoped_bot.is_none() {
        let mut matched = state
            .groups
            .values()
            .filter(|group| state.reads_group(group.id, viewer).is_some())
            .filter(|group| arguments.chat.is_none_or(|named| named == group.id))
            .filter(|group| {
                group.canvas.as_ref().is_some_and(|canvas| {
                    in_range(canvas.updated_at)
                        && older_than(
                            cursor.and_then(|cursor| cursor.canvas),
                            canvas.updated_at,
                            group.id,
                        )
                        && neha::search::fold_search_text(&canvas.content).contains(&needle)
                })
            })
            .collect::<Vec<_>>();
        matched.sort_by(|left, right| {
            let left_canvas = left
                .canvas
                .as_ref()
                .expect("a matched Group holds a Canvas");
            let right_canvas = right
                .canvas
                .as_ref()
                .expect("a matched Group holds a Canvas");
            right_canvas
                .updated_at
                .cmp(&left_canvas.updated_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        let more = matched.len() > limit;
        matched.truncate(limit);
        next.canvas = matched.last().and_then(|group| {
            group.canvas.as_ref().map(|canvas| SearchTimeCursor {
                at: canvas.updated_at,
                id: group.id,
            })
        });
        let results = matched
            .into_iter()
            .filter_map(|group| {
                let canvas = group.canvas.as_ref()?;
                let snippet = search_snippet(&canvas.content, &needle)?;
                Some(SearchResult {
                    id: group.id,
                    place: Some(group.id),
                    message: None,
                    title: Some(group.name.clone()),
                    snippet: Some(snippet),
                    author: Some(canvas.updated_by),
                    acting: None,
                    at: Some(canvas.updated_at),
                    archived: None,
                })
            })
            .collect::<Vec<_>>();
        if !results.is_empty() {
            groups.push(SearchGroup {
                kind: SearchKind::Canvas,
                results,
                more,
            });
        }
    }

    let next_cursor = groups.iter().any(|group| group.more).then_some(next);
    Ok(SearchResults {
        groups,
        next_cursor,
    })
}

/// Returns whether a time-ordered result is strictly older than `cursor` in
/// the shared `time DESC, id ASC` search order.
///
/// A kind with no cursor keeps every match; the cursor from one page records
/// the last result it showed, so the next page never repeats it.
fn older_than(cursor: Option<SearchTimeCursor>, at: neha::time::Timestamp, id: Id) -> bool {
    cursor.is_none_or(|cursor| at < cursor.at || (at == cursor.at && id > cursor.id))
}

/// The historical Conversation read law, including retained private Chats.
fn readable_chat(state: &State, viewer: Id, arguments: &Search, chat: Id) -> bool {
    if !state.reads_container(chat, viewer) {
        return false;
    }
    if let Some(named) = arguments.chat
        && named != chat
    {
        return false;
    }
    if let Some(bot) = arguments.bot {
        return state
            .chat_with(bot, viewer)
            .is_some_and(|mine| mine.id == chat);
    }
    true
}

/// Collects the newest matches one kind returns, whether older ones exist, and
/// the position of the last result shown.
///
/// The items arrive newest first, so the collection stops at the page size
/// after it sees one more match: that match proves older results exist. The
/// last shown result's position becomes the kind's next-page cursor.
fn matches_newest_first<'a, T: 'a>(
    items: impl Iterator<Item = &'a T>,
    limit: usize,
    mut matched: impl FnMut(&'a T) -> Option<(SearchResult, SearchSeqCursor)>,
) -> (Vec<SearchResult>, bool, Option<SearchSeqCursor>) {
    let mut results = Vec::new();
    let mut more = false;
    let mut last = None;
    for item in items {
        let Some((result, cursor)) = matched(item) else {
            continue;
        };
        if results.len() == limit {
            more = true;
            break;
        }
        last = Some(cursor);
        results.push(result);
    }

    (results, more, last)
}

/// Returns a Message's words around the query they matched.
///
/// Matching ignores case, so the match is found on the folded text and the
/// window is cut from the original: every cut falls on a character boundary
/// and the matched words stay in the window.
fn search_snippet(text: &str, needle: &str) -> Option<String> {
    let characters: Vec<(usize, char)> = text.char_indices().collect();
    if characters.is_empty() {
        return None;
    }
    let (folded, offsets) = neha::search::fold_search_text_with_offsets(text);
    let starts: Vec<(usize, usize)> = offsets
        .into_iter()
        .enumerate()
        .map(|(index, byte)| (byte, index))
        .collect();
    let found = folded.find(needle)?;
    let end_folded = found + needle.len();
    // The first original character the match covers, and the one after its
    // last character.
    let first = starts.iter().rev().find(|(byte, _)| *byte <= found)?.1;
    let last = starts.iter().rev().find(|(byte, _)| *byte < end_folded)?.1;
    let start = first.saturating_sub(SEARCH_SNIPPET_LEAD_CHARS);
    let matched = last + 1 - first;
    let window = SEARCH_SNIPPET_CHARS.max(matched + SEARCH_SNIPPET_LEAD_CHARS);
    let end = (start + window).min(characters.len());
    let start_byte = characters[start].0;
    let end_byte = characters.get(end).map_or(text.len(), |(byte, _)| *byte);
    let mut snippet =
        strip_line_markdown_with(&text[start_byte..end_byte], fenced_before(text, start_byte))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
    if start > 0 {
        snippet.insert(0, '…');
    }
    if end < characters.len() {
        snippet.push('…');
    }

    Some(snippet)
}

/// Returns a Message's first words, as a File result shows where it was sent.
fn search_preview(text: &str) -> Option<String> {
    let mut preview = strip_line_markdown(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if preview.is_empty() {
        return None;
    }
    if let Some((cut, _)) = preview.char_indices().nth(SEARCH_SNIPPET_CHARS) {
        preview.truncate(cut);
        preview.push('…');
    }

    Some(preview)
}

/// Strips the Markdown that opens a line before the line's words are joined
/// into one preview line.
///
/// A heading, quote, list, or task-list marker belongs to the line's shape,
/// not to its words: a result that collapsed `## Notes` into `## Notes` would
/// show raw syntax. Inline emphasis is left to the client's plain-text
/// preview, which still sees the marker.
fn strip_line_markdown(text: &str) -> String {
    strip_line_markdown_with(text, false)
}

/// Whether a fenced code block is open where `byte` starts.
///
/// A snippet can begin in the middle of a fence, where the slice alone cannot
/// show that its lines are code; the whole text answers it.
fn fenced_before(text: &str, byte: usize) -> bool {
    let mut fenced = false;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if offset >= byte {
            break;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        }
        offset += line.len();
    }
    fenced
}

fn strip_line_markdown_with(text: &str, mut fenced: bool) -> String {
    text.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            // A fenced code block keeps its lines as written: `#` and `-`
            // inside a fence are code, not a heading or a list.
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                fenced = !fenced;
                return String::new();
            }
            if fenced {
                return line.to_owned();
            }
            let mut rest = trimmed;
            loop {
                let stripped = strip_one_line_prefix(rest);
                if stripped.len() == rest.len() {
                    break;
                }
                rest = stripped;
            }
            rest.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Removes one heading, quote, or list marker from the start of a line.
fn strip_one_line_prefix(line: &str) -> &str {
    let bytes = line.as_bytes();
    // A heading: one to six '#' followed by a space.
    let hashes = bytes.iter().take_while(|byte| **byte == b'#').count();
    if (1..=6).contains(&hashes) && bytes.get(hashes) == Some(&b' ') {
        return line[hashes + 1..].trim_start();
    }
    // A quote marker.
    if bytes.first() == Some(&b'>') {
        return line[1..].trim_start();
    }
    // A task-list item, then any other bullet or an ordered marker.
    if let Some(rest) = strip_list_marker(line) {
        let rest = rest.trim_start();
        if let Some(after) = rest
            .strip_prefix("[ ]")
            .or_else(|| rest.strip_prefix("[x]"))
            .or_else(|| rest.strip_prefix("[X]"))
        {
            return after.trim_start();
        }
        return rest;
    }
    line
}

/// Removes one bullet (`-`, `*`, `+`) or ordered (`1.`, `1)`) marker.
fn strip_list_marker(line: &str) -> Option<&str> {
    let mut chars = line.chars();
    let first = chars.next()?;
    if matches!(first, '-' | '*' | '+') {
        let rest = chars.as_str();
        return rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'));
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let marker = line[digits..].chars().next()?;
    if matches!(marker, '.' | ')') {
        let rest = &line[digits + marker.len_utf8()..];
        return rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'));
    }
    None
}

/// Answers `search`: the Messages and Files matching one query.
pub(crate) async fn search_command(
    context: &ChatsEnv<'_>,
    account: &Account,
    arguments: neha::surface::Search,
) -> Result<Outcome, ApiError> {
    let result = search(context, account.id, &arguments).await?;
    Outcome::read(result)
}

#[cfg(test)]
mod tests {
    use super::{search_preview, search_snippet};

    #[test]
    fn a_snippet_keeps_the_matched_words_on_a_character_boundary() {
        let text = "the quarterly Budget review is on Friday";
        assert_eq!(
            search_snippet(text, "budget").as_deref(),
            Some(text),
            "a short Message shows whole"
        );
        assert_eq!(
            search_snippet("Grüße aus Berlin", "grüße").as_deref(),
            Some("Grüße aus Berlin"),
            "the match ignores case beyond ASCII"
        );
        assert_eq!(search_snippet("nothing here", "budget"), None);
        let long = format!("{} budget {}", "é".repeat(200), "é".repeat(200));
        let snippet = search_snippet(&long, "budget").unwrap();
        assert!(snippet.contains("budget"));
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        assert!(snippet.chars().count() <= 162);
        // A match longer than the window widens it, so the whole match shows
        // rather than being cut in half. The match starts past the lead so a
        // window that does not widen cuts its end: the test fails then.
        let long_query = format!("budget-ish{}", "é".repeat(130));
        let long_match = format!(
            "{}budget-ish{}{}",
            "é".repeat(60),
            "é".repeat(130),
            "é".repeat(20)
        );
        let snippet = search_snippet(&long_match, &long_query).unwrap();
        assert!(snippet.contains(&long_query), "the whole match shows");
        assert!(snippet.chars().count() > 160);
        assert_eq!(
            search_preview("  the   budget\nsheet ").as_deref(),
            Some("the budget sheet")
        );
    }

    #[test]
    fn a_preview_strips_a_line_opening_markdown_marker() {
        assert_eq!(
            search_snippet("## Notes\n- the budget sheet", "budget").as_deref(),
            Some("Notes the budget sheet"),
            "a heading marker never reaches the one-line snippet"
        );
        assert_eq!(
            search_preview("# Plan\n\n> quoted\n1. first\n- [x] done").as_deref(),
            Some("Plan quoted first done")
        );
        assert_eq!(
            search_preview("ship #1 and -1 items").as_deref(),
            Some("ship #1 and -1 items"),
            "a marker that opens no line stays"
        );
        assert_eq!(
            search_preview("intro\n```md\n# code heading\n- code item\n```\n- real item")
                .as_deref(),
            Some("intro # code heading - code item real item"),
            "a fenced block keeps its lines"
        );
    }

    #[test]
    fn a_snippet_beginning_inside_a_fence_keeps_code_lines() {
        let text = "intro\n```\n# code\n```\n- item";
        let snippet = search_snippet(text, "code").expect("a snippet");
        assert!(
            snippet.contains("# code"),
            "a window inside a fence must not strip the code's marker: {snippet}"
        );
    }

    #[test]
    fn searchable_message_text_includes_view_card_content() {
        let message = neha_record::state::MessageView {
            task_status: None,
            id: neha::id::Id::new(),
            chat: neha::id::Id::new(),
            author: neha::record::Author::Bot(neha::id::Id::new()),
            acting: None,
            text: String::new(),
            file: None,
            files: Vec::new(),
            card: Some(neha::record::CardData {
                kind: neha::record::VIEW_CARD_KIND.to_owned(),
                file: None,
                input: Some(serde_json::json!({
                    "title": "Release readiness",
                    "body": [{"kind": "detail", "label": "Region", "value": "eu-west-1"}],
                })),
                result: None,
                csp: None,
                server: None,
                permissions: None,
                question: None,
            }),
            app_context: Vec::new(),
            at: neha::time::Timestamp::UNIX_EPOCH,
            seq: neha::seq::Seq::from_i64(1).unwrap(),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            thread_id: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,
            automation: None,
            source_channel: None,
        };
        let searchable = neha_record::state::chats::searchable_message_text(&message);
        let snippet = search_snippet(&searchable, "eu-west-1").expect("matches card detail");
        assert!(snippet.contains("eu-west-1"));
    }
}
