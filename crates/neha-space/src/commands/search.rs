//! The Search command: bounded, permission-filtered matches across the
//! record's Messages, Files, Bots, and Groups.
//!
//! Search is a pure projection read. It never writes, and every result is
//! filtered by the same conversation and Bot access rules as the views the
//! caller reads directly.

use neha::id::Id;
use neha::surface::{Search, SearchGroup, SearchKind, SearchResult, SearchResults};

use crate::server::ApiError;
use crate::state::{BotView, State};

/// The newest matches one kind's group carries.
const SEARCH_RECENT_MATCHES: usize = 20;
/// The matches one kind's group carries when the caller widens to older ones.
const SEARCH_WIDENED_MATCHES: usize = 100;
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
pub(super) fn search(
    state: &State,
    viewer: Id,
    arguments: &Search,
) -> Result<SearchResults, ApiError> {
    let query = arguments.query.trim();
    if query.is_empty() {
        return Err(ApiError::invalid_argument(
            "a search needs words to look for",
        ));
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
    let needle = query.to_lowercase();
    let limit = if arguments.older {
        SEARCH_WIDENED_MATCHES
    } else {
        SEARCH_RECENT_MATCHES
    };
    let in_range = |at: neha::time::Timestamp| {
        arguments.since.is_none_or(|since| at >= since)
            && arguments.until.is_none_or(|until| at <= until)
    };
    // Bot results keep the usable-Bot scope. Chat content uses the caller's
    // owned Chat instead, so a retained Chat stays searchable after revocation.
    let scoped_bot = arguments.bot.map(|bot| state.can_use_bot(bot, viewer));
    // The Chats and Groups the caller can read: the caller's own Chats, and
    // the Groups the caller belongs to once the record holds Groups. Another
    // User's Chat answers no content, and a Bot scope limits content to that
    // Bot's Chat.
    let readable = |chat: Id| {
        if state.owned_chat(chat, viewer).is_none() && state.reads_group(chat, viewer).is_none() {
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
    };
    let mut groups = Vec::new();

    let (messages, messages_more) =
        matches_newest_first(state.messages.iter().rev(), limit, |message| {
            if !readable(message.chat)
                || (arguments.file && message.file.is_none())
                || !in_range(message.at)
            {
                return None;
            }
            let snippet = search_snippet(&message.text, &needle)?;
            Some(SearchResult {
                id: message.id,
                place: Some(message.chat),
                message: Some(message.id),
                title: None,
                snippet: Some(snippet),
                author: Some(message.author),
                acting: message.acting,
                at: Some(message.at),
            })
        });
    if !messages.is_empty() {
        groups.push(SearchGroup {
            kind: SearchKind::Message,
            results: messages,
            more: messages_more,
        });
    }

    let (files, files_more) = matches_newest_first(state.files.iter().rev(), limit, |file| {
        if !readable(file.chat) || !in_range(file.at) {
            return None;
        }
        if !file.name.to_lowercase().contains(&needle) {
            return None;
        }
        // A File opens at the Message that carried it; an upload that never
        // became a Message opens nothing, and names no place inside it.
        let carrier = state
            .messages
            .iter()
            .find(|message| message.chat == file.chat && message.file == Some(file.id));
        Some(SearchResult {
            id: file.id,
            place: Some(file.chat),
            message: carrier.map(|message| message.id),
            title: Some(file.name.clone()),
            snippet: carrier.and_then(|message| search_preview(&message.text)),
            author: Some(file.author),
            acting: file.acting,
            at: Some(file.at),
        })
    });
    if !files.is_empty() {
        groups.push(SearchGroup {
            kind: SearchKind::File,
            results: files,
            more: files_more,
        });
    }

    // A Chat scope holds that Chat's record, and a File narrowing holds
    // Messages and Files, so neither names a Bot.
    if arguments.chat.is_none() && !arguments.file {
        let mut matched: Vec<&BotView> = state
            .bots
            .values()
            .filter(|bot| bot.access.allows(bot.owner, viewer))
            .filter(|bot| match scoped_bot {
                Some(Some(scope)) => scope.id == bot.id,
                Some(None) => false,
                None => true,
            })
            .filter(|bot| in_range(bot.created))
            .filter(|bot| bot.name.to_lowercase().contains(&needle))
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
            .filter(|group| group.name.to_lowercase().contains(&needle))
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
                })
                .collect();
            groups.push(SearchGroup {
                kind: SearchKind::Group,
                results,
                more,
            });
        }
    }

    Ok(SearchResults { groups })
}

/// Collects the newest matches one kind returns, and whether older ones exist.
///
/// The items arrive newest first, so the collection stops at the page size
/// after it sees one more match: that match is the `more` the caller widens
/// to.
fn matches_newest_first<'a, T: 'a>(
    items: impl Iterator<Item = &'a T>,
    limit: usize,
    mut matched: impl FnMut(&'a T) -> Option<SearchResult>,
) -> (Vec<SearchResult>, bool) {
    let mut results = Vec::new();
    let mut more = false;
    for item in items {
        let Some(result) = matched(item) else {
            continue;
        };
        if results.len() == limit {
            more = true;
            break;
        }
        results.push(result);
    }

    (results, more)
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
    // Fold each character, remembering the folded byte offset it starts at.
    let mut folded = String::new();
    let mut starts: Vec<(usize, usize)> = Vec::with_capacity(characters.len());
    for (index, (_, character)) in characters.iter().enumerate() {
        starts.push((folded.len(), index));
        folded.extend(character.to_lowercase());
    }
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
    let mut snippet = text[start_byte..end_byte]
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
    let mut preview = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if preview.is_empty() {
        return None;
    }
    if let Some((cut, _)) = preview.char_indices().nth(SEARCH_SNIPPET_CHARS) {
        preview.truncate(cut);
        preview.push('…');
    }

    Some(preview)
}

/// The search command's own rules: matching, grouping, narrowing, widening,
/// and the read laws.
#[cfg(test)]
mod search_tests {
    use neha::id::Id;
    use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
    use neha::record::Author;
    use neha::seq::Seq;
    use neha::surface::{FileSummary, Search, SearchKind};
    use neha::time::Timestamp;
    use neha::vault::{VaultBots, VaultKind};

    use super::{MAX_SEARCH_QUERY_BYTES, search, search_preview, search_snippet};
    use crate::state::{
        BotView, ChatStatus, ChatView, FileView, MemoryView, MessageView, State, VaultView,
    };

    fn at(microseconds: i64) -> Timestamp {
        Timestamp::from_microseconds(microseconds).unwrap()
    }

    fn seq(value: i64) -> Seq {
        Seq::from_i64(value).unwrap()
    }

    fn chat(chat: Id, owner: Id, bot: Id) -> ChatView {
        ChatView {
            id: chat,
            owner,
            bot,
            status: ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
        }
    }

    fn message(chat: Id, author: Author, at: Timestamp, seq: Seq, text: &str) -> MessageView {
        MessageView {
            id: Id::new(),
            chat,
            author,
            acting: None,
            text: text.to_owned(),
            file: None,
            card: None,
            at,
            seq,
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
        }
    }

    fn file(chat: Id, author: Author, name: &str, at: Timestamp, seq: Seq) -> FileView {
        FileSummary {
            id: Id::new(),
            chat,
            name: name.to_owned(),
            media_type: "application/octet-stream".to_owned(),
            size: 1,
            sha256: "a".repeat(64),
            author,
            acting: None,
            at,
            seq,
        }
    }

    fn bot(id: Id, owner: Id, name: &str, chat: Id, created: Timestamp) -> BotView {
        BotView {
            id,
            owner,
            access: neha::record::BotAccess::OwnerOnly,
            manage_bots: false,
            name: name.to_owned(),
            instructions: None,
            computer: Id::new(),
            chat,
            created,
            full_access: false,
            grants: Vec::new(),
            thinking: None,
            model: None,
            model_name: None,
            skills: Vec::new(),
            mcps: Vec::new(),
            picture: None,
            response_mode: neha::surface::BotResponseMode::Mentions,
            usage: Default::default(),
        }
    }

    fn query() -> Search {
        Search {
            query: "budget".to_owned(),
            chat: None,
            bot: None,
            file: false,
            since: None,
            until: None,
            older: false,
        }
    }

    /// The kinds the answer groups, in the order it lists them.
    fn kinds(answer: &neha::surface::SearchResults) -> Vec<SearchKind> {
        answer.groups.iter().map(|group| group.kind).collect()
    }

    fn texts(answer: &neha::surface::SearchResults, kind: SearchKind) -> Vec<String> {
        answer
            .groups
            .iter()
            .find(|group| group.kind == kind)
            .map(|group| {
                group
                    .results
                    .iter()
                    .map(|result| {
                        result
                            .snippet
                            .clone()
                            .or_else(|| result.title.clone())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_search_groups_every_kind_newest_first() {
        let viewer = Id::new();
        let scout = Id::new();
        let scout_chat = Id::new();
        let mut state = State::default();
        state
            .chats
            .insert(scout_chat, chat(scout_chat, viewer, scout));
        state
            .bots
            .insert(scout, bot(scout, viewer, "Budgeteer", scout_chat, at(10)));
        let older = message(
            scout_chat,
            Author::User(viewer),
            at(20),
            seq(2),
            "the Budget was approved",
        );
        let newer = message(
            scout_chat,
            Author::Bot(scout),
            at(30),
            seq(3),
            "a second budget line",
        );
        state.messages.push(older);
        state.messages.push(newer);
        state.messages.push(message(
            scout_chat,
            Author::User(viewer),
            at(40),
            seq(4),
            "nothing about money",
        ));
        let mut report = file(
            scout_chat,
            Author::Bot(scout),
            "budget.xlsx",
            at(50),
            seq(5),
        );
        let carrier = {
            let mut carrier = message(
                scout_chat,
                Author::Bot(scout),
                at(60),
                seq(6),
                "the sheet is attached",
            );
            carrier.file = Some(report.id);
            carrier
        };
        state.messages.push(carrier.clone());
        report.seq = seq(7);
        state.files.push(report);
        state.files.push(file(
            scout_chat,
            Author::User(viewer),
            "notes.txt",
            at(70),
            seq(8),
        ));

        let answer = search(&state, viewer, &query()).unwrap();

        assert_eq!(
            kinds(&answer),
            [SearchKind::Message, SearchKind::File, SearchKind::Bot],
            "the answer groups each kind it matched"
        );
        assert_eq!(
            texts(&answer, SearchKind::Message),
            ["a second budget line", "the Budget was approved"],
            "the newest Message comes first"
        );
        let files = &answer.groups[1].results[0];
        assert_eq!(files.title.as_deref(), Some("budget.xlsx"));
        assert_eq!(files.place, Some(scout_chat));
        assert_eq!(
            files.message,
            Some(carrier.id),
            "a File opens at its Message"
        );
        assert_eq!(files.snippet.as_deref(), Some("the sheet is attached"));
        let bots = &answer.groups[2].results[0];
        assert_eq!(bots.title.as_deref(), Some("Budgeteer"));
        assert_eq!(bots.place, Some(scout_chat));
        assert_eq!(bots.at, Some(at(10)), "a Bot shows when it was created");
    }

    #[test]
    fn a_search_narrows_to_a_chat_a_bot_a_file_and_a_time_range() {
        let viewer = Id::new();
        let first_bot = Id::new();
        let first_chat = Id::new();
        let second_bot = Id::new();
        let second_chat = Id::new();
        let mut state = State::default();
        state
            .chats
            .insert(first_chat, chat(first_chat, viewer, first_bot));
        state
            .chats
            .insert(second_chat, chat(second_chat, viewer, second_bot));
        state.bots.insert(
            first_bot,
            bot(first_bot, viewer, "Budgeteer", first_chat, at(10)),
        );
        state.bots.insert(
            second_bot,
            bot(second_bot, viewer, "Budget Keeper", second_chat, at(20)),
        );
        state.messages.push(message(
            first_chat,
            Author::User(viewer),
            at(100),
            seq(2),
            "budget in the first Chat",
        ));
        state.messages.push(message(
            second_chat,
            Author::User(viewer),
            at(300),
            seq(3),
            "budget in the second Chat",
        ));
        let first_file = file(
            first_chat,
            Author::User(viewer),
            "budget-one.csv",
            at(110),
            seq(4),
        );
        let second_file = file(
            second_chat,
            Author::User(viewer),
            "budget-two.csv",
            at(310),
            seq(5),
        );
        state.files.push(first_file.clone());
        state.files.push(second_file);
        // One Message carries a File, one does not.
        let carrying = {
            let mut carrying = message(
                first_chat,
                Author::User(viewer),
                at(120),
                seq(6),
                "the budget attachment",
            );
            carrying.file = Some(first_file.id);
            carrying
        };
        state.messages.push(carrying);

        let scoped = Search {
            chat: Some(first_chat),
            ..query()
        };
        let answer = search(&state, viewer, &scoped).unwrap();
        assert_eq!(
            kinds(&answer),
            [SearchKind::Message, SearchKind::File],
            "a Chat scope holds that Chat's record, and no Bot"
        );
        assert_eq!(
            texts(&answer, SearchKind::Message),
            ["the budget attachment", "budget in the first Chat"]
        );

        let scoped = Search {
            bot: Some(second_bot),
            ..query()
        };
        let answer = search(&state, viewer, &scoped).unwrap();
        assert_eq!(
            texts(&answer, SearchKind::Message),
            ["budget in the second Chat"],
            "a Bot scope holds that Bot's Chat"
        );
        assert_eq!(
            texts(&answer, SearchKind::Bot),
            ["Budget Keeper"],
            "a Bot scope holds the Bot itself"
        );

        let narrowed = Search {
            file: true,
            ..query()
        };
        let answer = search(&state, viewer, &narrowed).unwrap();
        assert_eq!(
            kinds(&answer),
            [SearchKind::Message, SearchKind::File],
            "a File narrowing holds Messages and Files, and no Bot"
        );
        assert_eq!(
            texts(&answer, SearchKind::Message),
            ["the budget attachment"],
            "a File narrowing holds only Messages that carry a File"
        );

        let ranged = Search {
            since: Some(at(250)),
            until: Some(at(320)),
            ..query()
        };
        let answer = search(&state, viewer, &ranged).unwrap();
        assert_eq!(
            texts(&answer, SearchKind::Message),
            ["budget in the second Chat"],
            "a time range holds what the record holds inside it"
        );
        assert_eq!(
            texts(&answer, SearchKind::File),
            ["budget-two.csv"],
            "a time range narrows Files too"
        );
        assert!(
            answer
                .groups
                .iter()
                .all(|group| group.kind != SearchKind::Bot),
            "a Bot created before the range is not inside it"
        );
    }

    #[test]
    fn a_search_widens_to_older_matches() {
        let viewer = Id::new();
        let scout = Id::new();
        let scout_chat = Id::new();
        let mut state = State::default();
        state
            .chats
            .insert(scout_chat, chat(scout_chat, viewer, scout));
        state
            .bots
            .insert(scout, bot(scout, viewer, "Scout", scout_chat, at(1)));
        for index in 0..25 {
            state.messages.push(message(
                scout_chat,
                Author::User(viewer),
                at(100 + i64::from(index)),
                seq(i64::from(index) + 2),
                &format!("budget line {index}"),
            ));
        }

        let recent = search(&state, viewer, &query()).unwrap();
        let group = recent
            .groups
            .iter()
            .find(|group| group.kind == SearchKind::Message)
            .unwrap();
        assert_eq!(group.results.len(), 20, "the recent page is bounded");
        assert!(group.more, "the older matches are named");
        assert_eq!(
            group.results[0].snippet.as_deref(),
            Some("budget line 24"),
            "the newest match comes first"
        );

        let widened = search(
            &state,
            viewer,
            &Search {
                older: true,
                ..query()
            },
        )
        .unwrap();
        let group = widened
            .groups
            .iter()
            .find(|group| group.kind == SearchKind::Message)
            .unwrap();
        assert_eq!(group.results.len(), 25, "widening holds the older matches");
        assert!(
            !group.more,
            "a widened answer that holds every match is complete"
        );
        assert_eq!(
            group.results.last().unwrap().snippet.as_deref(),
            Some("budget line 0")
        );
    }

    #[test]
    fn a_search_reads_only_the_callers_chats_and_bots() {
        let viewer = Id::new();
        let stranger = Id::new();
        let viewer_bot = Id::new();
        let viewer_chat = Id::new();
        let stranger_bot = Id::new();
        let stranger_chat = Id::new();
        let mut state = State::default();
        state
            .chats
            .insert(viewer_chat, chat(viewer_chat, viewer, viewer_bot));
        state
            .chats
            .insert(stranger_chat, chat(stranger_chat, stranger, stranger_bot));
        state.bots.insert(
            viewer_bot,
            bot(viewer_bot, viewer, "Scout", viewer_chat, at(10)),
        );
        state.bots.insert(
            stranger_bot,
            bot(stranger_bot, stranger, "Budgeteer", stranger_chat, at(20)),
        );
        state.messages.push(message(
            stranger_chat,
            Author::User(stranger),
            at(100),
            seq(2),
            "the budget of another User",
        ));
        state.files.push(file(
            stranger_chat,
            Author::User(stranger),
            "budget-secret.csv",
            at(110),
            seq(3),
        ));
        // A memory entry and a Vault entry hold the words too, and neither is
        // part of the record a search reads.
        state.memories.push(MemoryView {
            memory: Id::new(),
            bot: viewer_bot,
            kind: MemoryKind::Note,
            scope: MemoryScope::Owner,
            scope_id: None,
            author: viewer_bot,
            author_bot: true,
            acting: viewer,
            source: Id::new(),
            source_kind: MemorySourceKind::Message,
            text: "the budget is a secret".to_owned(),
            at: at(4),
            seq: seq(4),
            superseded: false,
            superseded_by: None,
        });
        state.vault.push(VaultView {
            entry: Id::new(),
            owner: viewer,
            kind: VaultKind::Secret,
            name: "budget-key".to_owned(),
            label: "The budget key".to_owned(),
            hint: "the key for the budget sheet".to_owned(),
            bots: VaultBots::All,
            sealed: None,
            seq: seq(5),
        });

        let answer = search(&state, viewer, &query()).unwrap();

        assert_eq!(answer.groups.len(), 0, "the caller reads no such record");
    }

    #[test]
    fn a_search_reads_at_most_its_query_cap() {
        let viewer = Id::new();
        let state = State::default();
        let longest = Search {
            query: "a".repeat(MAX_SEARCH_QUERY_BYTES),
            ..query()
        };
        assert!(
            search(&state, viewer, &longest).is_ok(),
            "the cap itself is inside it"
        );
        let longer = Search {
            query: "a".repeat(MAX_SEARCH_QUERY_BYTES + 1),
            ..query()
        };
        let error = search(&state, viewer, &longer).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("a search looks for at most {MAX_SEARCH_QUERY_BYTES} bytes")
        );
    }

    #[test]
    fn a_widened_search_still_answers_one_bounded_page() {
        let viewer = Id::new();
        let scout = Id::new();
        let scout_chat = Id::new();
        let mut state = State::default();
        state
            .chats
            .insert(scout_chat, chat(scout_chat, viewer, scout));
        state
            .bots
            .insert(scout, bot(scout, viewer, "Scout", scout_chat, at(1)));
        for index in 0..125 {
            state.messages.push(message(
                scout_chat,
                Author::User(viewer),
                at(100 + i64::from(index)),
                seq(i64::from(index) + 2),
                &format!("budget line {index}"),
            ));
        }

        let widened = search(
            &state,
            viewer,
            &Search {
                older: true,
                ..query()
            },
        )
        .unwrap();
        let group = widened
            .groups
            .iter()
            .find(|group| group.kind == SearchKind::Message)
            .unwrap();
        assert_eq!(group.results.len(), 100, "a widened answer is one page");
        assert!(group.more, "the page that remains is named");
        assert_eq!(
            group.results[0].snippet.as_deref(),
            Some("budget line 124"),
            "the newest match comes first"
        );
        assert_eq!(
            group.results.last().unwrap().snippet.as_deref(),
            Some("budget line 25"),
            "the page holds the newest hundred"
        );
    }

    #[test]
    fn a_search_orders_matching_bots_newest_first() {
        let viewer = Id::new();
        let mut state = State::default();
        for (name, created) in [
            ("Budgeteer", 10),
            ("Budget Scout", 30),
            ("Budget Keeper", 20),
        ] {
            let id = Id::new();
            state
                .bots
                .insert(id, bot(id, viewer, name, Id::new(), at(created)));
        }

        let answer = search(&state, viewer, &query()).unwrap();

        assert_eq!(
            texts(&answer, SearchKind::Bot),
            ["Budget Scout", "Budget Keeper", "Budgeteer"],
            "the newest Bot comes first"
        );
    }

    #[test]
    fn a_search_scope_the_caller_cannot_read_answers_nothing() {
        let viewer = Id::new();
        let stranger = Id::new();
        let viewer_bot = Id::new();
        let viewer_chat = Id::new();
        let stranger_bot = Id::new();
        let stranger_chat = Id::new();
        let mut state = State::default();
        state
            .chats
            .insert(viewer_chat, chat(viewer_chat, viewer, viewer_bot));
        state
            .chats
            .insert(stranger_chat, chat(stranger_chat, stranger, stranger_bot));
        state.bots.insert(
            viewer_bot,
            bot(viewer_bot, viewer, "Scout", viewer_chat, at(10)),
        );
        state.bots.insert(
            stranger_bot,
            bot(stranger_bot, stranger, "Budgeteer", stranger_chat, at(20)),
        );
        state.messages.push(message(
            viewer_chat,
            Author::User(viewer),
            at(100),
            seq(2),
            "the budget of the caller",
        ));

        for scoped in [
            Search {
                chat: Some(stranger_chat),
                ..query()
            },
            Search {
                bot: Some(stranger_bot),
                ..query()
            },
        ] {
            let answer = search(&state, viewer, &scoped).unwrap();
            assert!(
                answer.groups.is_empty(),
                "a scope the caller cannot read answers nothing, and never widens the search"
            );
        }
    }

    #[test]
    fn a_search_refuses_no_words_and_a_backwards_range() {
        let viewer = Id::new();
        let state = State::default();
        let empty = Search {
            query: "   ".to_owned(),
            ..query()
        };
        assert!(search(&state, viewer, &empty).is_err());
        let backwards = Search {
            since: Some(at(200)),
            until: Some(at(100)),
            ..query()
        };
        assert!(search(&state, viewer, &backwards).is_err());
    }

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
}
