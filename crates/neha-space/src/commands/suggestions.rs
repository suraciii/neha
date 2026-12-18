//! The read-only `chat_suggestions` command behind an empty Bot Chat.
//!
//! The command feeds one small, redacted context to the shared [`Assist`]
//! helper and answers with three starting prompts. Everything it reads lives
//! in the hot projection: Bot metadata, its Computer's capabilities, its
//! enabled Skills and MCP server names, the readable recent Boards, and the
//! owner's Guidelines. It never reads the Vault, Chat bodies, Files, or
//! another User's private records.
//!
//! A context fingerprint — covering the redacted JSON only, never a clock
//! time — lets repeated opens of the same empty Chat answer from an in-memory
//! result cache without asking the Model again. A missing Model, a timeout, an
//! invalid or off-spec reply, or any Provider failure silently returns the
//! refined static suggestions instead. Only a reply that passes every rule
//! enters the result cache, and the raw Model reply never enters the shared
//! assist cache, so a rejected answer is retried on the next open.
//!
//! Validation is deterministic and lexical. Besides language, length,
//! punctuation, forbidden vocabulary, new-Bot inducement, collaboration, and
//! unavailable-capability checks, each of the three suggestions must start
//! with an imperative in its language and cover its assigned job in order:
//! today's current work, one capability the Bot actually has, and a way to
//! keep working over time. A valid paraphrase outside the cue lists falls
//! back to the static copy rather than risking an off-spec suggestion.
//!
//! [`Assist`]: crate::assist_llm::Assist

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde::Serialize;

use crate::assist_llm::{AssistKind, AssistPrompt, fingerprint};
use crate::commands::responses::ChatSuggestionsResult;
use crate::commands::{CommandContext, Outcome, json_error};
use crate::error::ApiError;
use crate::identity::Account;
use crate::state::{BoardView, BotView, State, StateAccess, TaskView};

/// The most approximate tokens one context input may spend.
///
/// The estimate counts every non-ASCII scalar as one token and every four
/// ASCII scalars as one token, which over-counts Chinese and JSON syntax, so
/// the real provider tokenizer stays under the 500-token budget.
pub(crate) const MAX_CONTEXT_TOKENS: usize = 500;

/// The most characters a Bot's description or working instructions may spend.
const BOT_TEXT_MAX_CHARS: usize = 500;

/// The most characters a Bot's name may spend.
const BOT_NAME_MAX_CHARS: usize = 80;

/// The most characters one Board title may spend.
const BOARD_TITLE_MAX_CHARS: usize = 80;

/// The most characters one Board description may spend.
const BOARD_DESCRIPTION_MAX_CHARS: usize = 160;

/// The most characters the owner's Guidelines may spend together.
const OWNER_GUIDELINES_MAX_CHARS: usize = 300;

/// The most recent Boards one context names.
const MAX_RECENT_BOARDS: usize = 3;

/// The most enabled Skill names one context lists.
const MAX_SKILL_NAMES: usize = 8;

/// The most connected MCP server names one context lists.
const MAX_MCP_NAMES: usize = 8;

/// The most characters one listed Skill or MCP server name may spend.
const LIST_NAME_MAX_CHARS: usize = 60;

/// How many characters one budget pass removes from the longest text field.
const BUDGET_TRIM_STEP: usize = 16;

/// The number of suggestions the command always answers with.
pub(crate) const SUGGESTION_COUNT: usize = 3;

/// How long one cached answer stays fresh.
const CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// The most cached answers one Space keeps.
const CACHE_CAPACITY: usize = 256;

/// The static system prefix of every suggestion request.
///
/// It comes first and never carries anything from the request, so a Provider's
/// prompt cache can reuse it across calls. The dynamic, redacted context
/// follows as the User Message.
pub(crate) const SUGGESTION_SYSTEM: &str = "\
You write the three starting suggestions shown in an empty chat with a personal assistant.
Return ONLY a JSON array of exactly three strings, for example [\"First suggestion\", \"Second suggestion\", \"Third suggestion\"]. Do not add markdown fences, keys, or any other text.
Each suggestion is what the user says to the assistant: a first-person imperative that starts with a verb, one plain sentence, no exclamation marks, and no emoji.
Write in the language named by locale in the context: zh means Simplified Chinese with 12 to 26 characters per suggestion; en means English with 6 to 14 words per suggestion.
The three suggestions must cover three different jobs, in order:
1. The most immediately useful next step grounded in the assistant's name, description, working instructions, and the user's recent boards.
2. The one most distinctive thing this assistant can actually do in its current setup: working on the user's computer, using installed plugins, reading images, or using connected tools.
3. A way Neha keeps working over time: planning steps, scheduling or repeating work, following up, or checking in.
Hard rules:
- Never suggest creating, adding, or setting up another Bot, assistant, agent, or helper.
- Mention only capabilities enabled in the context: if computer_kind is null, do not mention a computer, files, or folders; if has_screen is false, do not mention a screen, screenshots, or screen recordings; if reads_images is false, do not mention images, photos, or screenshots; if enabled_skills and connected_mcp are both empty, do not mention plugins, skills, or connected tools; if connected_mcp is empty, do not mention connected or external tools or services; if computer_kind is not local, do not call it this local computer.
- When solo_local is true, never suggest inviting colleagues, working with a team, or collaborating with other people.
- Never use internal vocabulary such as Space, MCP, Skill, Workspace, Subagent, Board, Token, Agent, or their Chinese equivalents (空间, 技能, 工作区, 子代理, 看板, 令牌, 智能体). Describe outcomes in everyday words.
- Do not ask questions, use filler, or invent private facts.";

/// The language one suggestion answer uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Locale {
    /// Simplified Chinese.
    Zh,
    /// English.
    En,
}

impl Locale {
    /// Normalizes the requested locale tag; an unknown or absent tag reads as
    /// English, the client's own default.
    pub(crate) fn parse(value: Option<&str>) -> Self {
        let Some(value) = value else {
            return Self::En;
        };
        if value.trim().to_ascii_lowercase().starts_with("zh") {
            Self::Zh
        } else {
            Self::En
        }
    }

    /// The canonical tag the context and cache share.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    /// The refined static suggestions for this language.
    ///
    /// Keep these in sync with the client's `chat.suggestion.*` fallback copy:
    /// the client shows them immediately and keeps them when the Model cannot
    /// answer. They obey the same length, length-of-roles, and forbidden-term
    /// rules as a Model reply.
    const fn fallback(self) -> [&'static str; SUGGESTION_COUNT] {
        match self {
            Self::Zh => [
                "帮我理清今天最该先做的一件事",
                "告诉我你现在最能帮上忙的事",
                "把本周要做的事排成几步按时跟进",
            ],
            Self::En => [
                "Help me pick the one thing to finish today.",
                "Tell me what you can do best for me now.",
                "Break this week into steps and follow up.",
            ],
        }
    }
}

/// The redacted context sent to the Model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct SuggestionContext {
    /// The normalized answer language.
    locale: &'static str,
    /// Whether the Space is a one-person Local edition.
    solo_local: bool,
    /// The Bot's visible identity and instructions.
    bot: BotContext,
    /// The capabilities actually available to this Bot.
    capabilities: CapabilityContext,
    /// The caller's own readable context.
    user_context: UserContext,
}

/// The Bot block of a suggestion context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct BotContext {
    /// Whether this is the caller's Primary Bot.
    is_primary: bool,
    /// Its name, bounded.
    name: String,
    /// Its one-line description, bounded to 500 characters.
    description: Option<String>,
    /// Its lasting working instructions, bounded to 500 characters.
    working_instructions: Option<String>,
}

/// The capability block of a suggestion context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct CapabilityContext {
    /// The Bot's Home Computer kind, when it resolves.
    computer_kind: Option<String>,
    /// Whether that Computer has a screen backend.
    has_screen: bool,
    /// Whether the Bot's selected Model reads images.
    reads_images: bool,
    /// The names of the Skills enabled for this Bot.
    enabled_skills: Vec<String>,
    /// The names of the MCP servers connected for this Bot.
    connected_mcp: Vec<String>,
}

/// The caller-owned block of a suggestion context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct UserContext {
    /// Up to three readable active Boards, most recently active first.
    recent_boards: Vec<BoardContext>,
    /// The owner-scope Guidelines the caller may read, bounded to 300 characters.
    owner_guidelines: String,
}

/// One recent Board's title and description.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct BoardContext {
    /// The Board's title, bounded.
    title: String,
    /// Its description, bounded.
    description: Option<String>,
}

impl SuggestionContext {
    /// Returns the rules the answer validation reads from this context.
    fn rules(&self) -> ValidationRules {
        let capabilities = &self.capabilities;
        ValidationRules {
            locale: match self.locale {
                "zh" => Locale::Zh,
                _ => Locale::En,
            },
            solo_local: self.solo_local,
            computer_kind: capabilities.computer_kind.clone(),
            has_screen: capabilities.has_screen,
            reads_images: capabilities.reads_images,
            has_skills: !capabilities.enabled_skills.is_empty(),
            has_mcp: !capabilities.connected_mcp.is_empty(),
            grounded_terms: grounding_terms(
                &self.bot.name,
                self.user_context
                    .recent_boards
                    .iter()
                    .map(|board| board.title.as_str()),
            ),
        }
    }
}

/// The boundary facts a suggestion answer must respect.
#[derive(Clone, Debug)]
struct ValidationRules {
    /// The language the answer must be written in.
    locale: Locale,
    /// Whether multi-person collaboration must stay out of every answer.
    solo_local: bool,
    /// The Bot's Home Computer kind, when it resolves.
    computer_kind: Option<String>,
    /// Whether a screen capability is actually available.
    has_screen: bool,
    /// Whether image reading is actually available.
    reads_images: bool,
    /// Whether any Skill is enabled for this Bot.
    has_skills: bool,
    /// Whether any MCP server is connected for this Bot.
    has_mcp: bool,
    /// Lowercased Latin words and Han runs from the Bot's name and the recent
    /// Boards' titles. Naming one grounds a suggestion in the current work.
    grounded_terms: Vec<String>,
}

impl ValidationRules {
    /// Whether installed plugins or Skills exist for the Model to mention.
    fn has_extensions(&self) -> bool {
        self.has_skills || self.has_mcp
    }

    /// Whether the Home Computer is the caller's local machine.
    fn has_local_computer(&self) -> bool {
        self.computer_kind
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("local"))
    }
}

/// Extracts the meaningful words of the Bot's name and recent Board titles.
///
/// Latin words shorter than three letters and Han runs shorter than two
/// scalars carry too little signal to prove grounding; the rest are lowercased
/// for English and kept verbatim for Chinese.
fn grounding_terms<'a>(
    bot_name: &'a str,
    board_titles: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let mut terms = Vec::new();
    for text in std::iter::once(bot_name).chain(board_titles) {
        for word in ascii_words(text) {
            if word.len() >= 3 && !GROUNDING_STOP_WORDS.contains(&word.as_str()) {
                terms.push(word);
            }
        }
        for run in cjk_runs(text) {
            if run.chars().count() >= 2 && !CJK_GROUNDING_STOP_WORDS.contains(&run) {
                terms.push(run.to_owned());
            }
        }
    }
    terms.sort();
    terms.dedup();
    terms
}

/// Contiguous Han runs of one string.
fn cjk_runs(text: &str) -> Vec<&str> {
    let mut runs = Vec::new();
    let mut start = None;
    for (index, ch) in text.char_indices() {
        if is_cjk(ch) {
            if start.is_none() {
                start = Some(index);
            }
        } else if let Some(begin) = start.take() {
            runs.push(&text[begin..index]);
        }
    }
    if let Some(begin) = start {
        runs.push(&text[begin..]);
    }
    runs
}

/// Common words that name no particular Bot or Board.
const GROUNDING_STOP_WORDS: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "that",
    "this",
    "from",
    "your",
    "you",
    "my",
    "our",
    "are",
    "was",
    "were",
    "has",
    "have",
    "had",
    "not",
    "but",
    "all",
    "any",
    "can",
    "will",
    "new",
    "bot",
    "bots",
    "task",
    "tasks",
    "work",
    "today",
    "week",
    "assistant",
    "helper",
];

/// Common Chinese words that name no particular Bot or Board.
const CJK_GROUNDING_STOP_WORDS: &[&str] = &[
    "助手",
    "机器人",
    "助理",
    "任务",
    "工作",
    "今天",
    "本周",
    "每周",
    "日常",
    "事项",
    "智能体",
];

/// One cached answer and when it expires.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedSuggestions {
    /// The three suggestions to answer with.
    suggestions: Vec<String>,
    /// When the entry stops answering.
    expires_at: Instant,
}

type CacheKey = (Id, [u8; 32]);

/// The bounded table behind one [`SuggestionCache`].
///
/// The clock is passed into [`SuggestionEntries::get_at`] and
/// [`SuggestionEntries::insert_at`] so tests prove TTL expiry, capacity
/// eviction, and Account isolation without sleeping.
struct SuggestionEntries {
    entries: HashMap<CacheKey, CachedSuggestions>,
}

impl SuggestionEntries {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Returns one fresh answer for this Account and fingerprint, dropping it
    /// when it is already expired.
    fn get_at(&mut self, account: Id, fingerprint: [u8; 32], now: Instant) -> Option<Vec<String>> {
        let key = (account, fingerprint);
        let entry = self.entries.get(&key)?;
        if now < entry.expires_at {
            return Some(entry.suggestions.clone());
        }
        self.entries.remove(&key);
        None
    }

    /// Stores one validated answer at `now`, dropping expired entries first.
    fn insert_at(
        &mut self,
        account: Id,
        fingerprint: [u8; 32],
        suggestions: Vec<String>,
        now: Instant,
    ) {
        self.entries.retain(|_, entry| entry.expires_at > now);
        let Some(expires_at) = now.checked_add(CACHE_TTL) else {
            return;
        };
        let key = (account, fingerprint);
        if !self.entries.contains_key(&key) && self.entries.len() >= CACHE_CAPACITY {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(
            key,
            CachedSuggestions {
                suggestions,
                expires_at,
            },
        );
    }
}

/// The command layer's in-memory cache of validated suggestion answers.
///
/// It is keyed by the acting Account and the redacted context fingerprint. A
/// cache hit answers before any Model resolution or Provider call. Only a
/// Model-generated answer that passed every validation rule is stored:
/// configuring a Model after an empty-Chat fallback takes effect at once, and
/// a transient Provider failure can recover on the next refresh. The cache is
/// bounded and expires entries at [`CACHE_TTL`].
pub(crate) struct SuggestionCache {
    entries: Mutex<SuggestionEntries>,
}

impl SuggestionCache {
    /// Builds an empty cache.
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(SuggestionEntries::new()),
        }
    }

    /// Returns one fresh Model answer for this Account and context fingerprint.
    fn get(&self, account: Id, fingerprint: [u8; 32]) -> Option<Vec<String>> {
        let mut entries = self.entries.lock().ok()?;
        entries.get_at(account, fingerprint, Instant::now())
    }

    /// Stores one validated Model answer at the current time.
    fn insert(&self, account: Id, fingerprint: [u8; 32], suggestions: Vec<String>) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        entries.insert_at(account, fingerprint, suggestions, Instant::now());
    }

    /// Returns one fresh answer at an injected clock time, for cache tests.
    #[cfg(test)]
    fn get_at(&self, account: Id, fingerprint: [u8; 32], now: Instant) -> Option<Vec<String>> {
        self.entries.lock().ok()?.get_at(account, fingerprint, now)
    }

    /// Stores one answer at an injected clock time, for cache tests.
    #[cfg(test)]
    fn insert_at(
        &self,
        account: Id,
        fingerprint: [u8; 32],
        suggestions: Vec<String>,
        now: Instant,
    ) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert_at(account, fingerprint, suggestions, now);
        }
    }

    /// Returns how many answers the cache holds, for command tests.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries
            .lock()
            .map(|entries| entries.entries.len())
            .unwrap_or(0)
    }
}

/// Returns the command's three suggestions for one empty Bot Chat.
pub(crate) async fn chat_suggestions(
    context: &CommandContext<'_>,
    account: &Account,
    bot: Id,
    locale: Option<&str>,
) -> Result<Outcome, ApiError> {
    let locale = Locale::parse(locale);
    let mut suggestion_context = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot_view = state
            .can_use_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let solo_local = context.deployment == crate::config::DeploymentMode::Local
            && super::accounts::members(&state).len() <= 1;
        build_context(&state, account, bot_view, locale, solo_local)
    };
    let input = serialize_within_budget(&mut suggestion_context)?;
    let rules = suggestion_context.rules();
    let fingerprint = fingerprint(AssistKind::ChatSuggestions, SUGGESTION_SYSTEM, &input);
    if let Some(suggestions) = context.plane.suggestions.get(account.id, fingerprint) {
        return answer(ChatSuggestionsResult {
            suggestions,
            from_model: true,
        });
    }
    let prompt = AssistPrompt::new(AssistKind::ChatSuggestions, SUGGESTION_SYSTEM, input);
    // The raw reply is validated below, so it must not enter the shared assist
    // cache: an invalid or off-spec answer has to be retried on the next open.
    // Only a reply that passes every rule enters the command cache above.
    let reply = context
        .plane
        .assist_complete_uncached(account.id, prompt)
        .await;
    let validated = reply
        .as_deref()
        .and_then(|output| validate_suggestions(output, &rules));
    let result = match validated {
        Some(suggestions) => {
            context
                .plane
                .suggestions
                .insert(account.id, fingerprint, suggestions.clone());
            ChatSuggestionsResult {
                suggestions,
                from_model: true,
            }
        }
        None => ChatSuggestionsResult {
            suggestions: fallback_suggestions(locale),
            from_model: false,
        },
    };
    answer(result)
}

/// Wraps one answer in the read-only command outcome.
fn answer(result: ChatSuggestionsResult) -> Result<Outcome, ApiError> {
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(result).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Builds the redacted context from the hot projection.
fn build_context(
    state: &State,
    account: &Account,
    bot: &BotView,
    locale: Locale,
    solo_local: bool,
) -> SuggestionContext {
    let computer = state.computers.get(&bot.computer);
    let capabilities = CapabilityContext {
        computer_kind: computer.map(|view| view.kind.clone()),
        has_screen: computer.is_some_and(|view| view.screen),
        reads_images: bot
            .model
            .and_then(|model| state.models.get(&model))
            .or_else(|| state.default_model())
            .is_some_and(|model| model.reads_images),
        enabled_skills: bot
            .skills
            .iter()
            .filter_map(|skill| {
                state
                    .skills
                    .iter()
                    .find(|view| view.id == *skill)
                    .map(|view| truncate_chars(&view.name, LIST_NAME_MAX_CHARS))
            })
            .take(MAX_SKILL_NAMES)
            .collect(),
        connected_mcp: bot
            .mcps
            .iter()
            .filter_map(|server| {
                state
                    .mcps
                    .iter()
                    .find(|view| view.server == *server)
                    .map(|view| truncate_chars(&view.name, LIST_NAME_MAX_CHARS))
            })
            .take(MAX_MCP_NAMES)
            .collect(),
    };
    SuggestionContext {
        locale: locale.as_str(),
        solo_local,
        bot: BotContext {
            is_primary: state.primary_bot(account.id) == Some(bot.id),
            name: truncate_chars(&bot.name, BOT_NAME_MAX_CHARS),
            description: bot
                .description
                .as_deref()
                .map(|text| truncate_chars(text, BOT_TEXT_MAX_CHARS)),
            working_instructions: bot
                .instructions
                .as_deref()
                .map(|text| truncate_chars(text, BOT_TEXT_MAX_CHARS)),
        },
        capabilities,
        user_context: UserContext {
            recent_boards: recent_boards(state, account),
            owner_guidelines: owner_guidelines(state, account.id, bot.id),
        },
    }
}

/// Returns up to three readable active Boards, most recently active first.
fn recent_boards(state: &State, account: &Account) -> Vec<BoardContext> {
    let administers = account.administers();
    let mut boards: Vec<(Seq, Timestamp, Id, &BoardView)> = state
        .boards
        .values()
        .filter(|board| !board.archived)
        .filter(|board| crate::board::readable(state, board, account.id, administers))
        .map(|board| {
            let latest = state
                .tasks
                .values()
                .filter(|task| task_in_board(state, board, task))
                .filter(|task| state.reads_container(task.group, account.id))
                .map(|task| task.changed_seq)
                .max()
                .unwrap_or(Seq::ZERO);
            (latest, board.created, board.board, board)
        })
        .collect();
    boards.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| right.2.cmp(&left.2))
    });
    boards.truncate(MAX_RECENT_BOARDS);
    boards
        .into_iter()
        .map(|(_, _, _, board)| BoardContext {
            title: truncate_chars(&board.name, BOARD_TITLE_MAX_CHARS),
            description: board
                .description
                .as_deref()
                .map(|text| truncate_chars(text, BOARD_DESCRIPTION_MAX_CHARS)),
        })
        .collect()
}

/// Whether one Task belongs to the Board, as a standalone Board or a legacy
/// Board attached to its Group.
fn task_in_board(state: &State, board: &BoardView, task: &TaskView) -> bool {
    if board.standalone {
        task.group == board.board
    } else {
        state
            .groups
            .get(&task.group)
            .is_some_and(|group| group.board_id == Some(board.board))
    }
}

/// Returns the owner-scope Guidelines the caller may read, joined and bounded.
fn owner_guidelines(state: &State, viewer: Id, bot: Id) -> String {
    let text = state
        .active_memories_of(bot)
        .into_iter()
        .filter(|entry| entry.kind == MemoryKind::Rule && entry.scope == MemoryScope::Owner)
        .filter(|entry| state.reads_memory(entry, viewer))
        .map(|entry| entry.text.trim())
        .filter(|entry| !entry.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    truncate_chars(&text, OWNER_GUIDELINES_MAX_CHARS)
}

/// Truncates one string to its first `max` Unicode scalars.
fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Estimates how many Provider tokens one serialized context spends.
///
/// Non-ASCII scalars count as one token each; ASCII scalars count as one token
/// per four characters, rounded up.
pub(crate) fn estimate_tokens(text: &str) -> usize {
    let mut ascii = 0_usize;
    let mut other = 0_usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    other + ascii.div_ceil(4)
}

/// Serializes the context, trimming its longest text fields until it fits the
/// [`MAX_CONTEXT_TOKENS`] budget.
fn serialize_within_budget(context: &mut SuggestionContext) -> Result<String, ApiError> {
    loop {
        let serialized = serde_json::to_string(context).map_err(json_error)?;
        if estimate_tokens(&serialized) <= MAX_CONTEXT_TOKENS {
            return Ok(serialized);
        }
        if !trim_longest_text(context) {
            break;
        }
    }
    // The JSON frame alone cannot exceed the budget; clearing the optional
    // lists and Boards still guards a future field addition.
    context.capabilities.enabled_skills.clear();
    context.capabilities.connected_mcp.clear();
    context.user_context.recent_boards.clear();
    serde_json::to_string(context).map_err(json_error)
}

/// Removes up to [`BUDGET_TRIM_STEP`] scalars from the longest non-empty text
/// field. Returns false when every text field is empty.
fn trim_longest_text(context: &mut SuggestionContext) -> bool {
    let mut fields: Vec<&mut String> = Vec::new();
    fields.push(&mut context.bot.name);
    if let Some(text) = context.bot.description.as_mut() {
        fields.push(text);
    }
    if let Some(text) = context.bot.working_instructions.as_mut() {
        fields.push(text);
    }
    fields.extend(context.capabilities.enabled_skills.iter_mut());
    fields.extend(context.capabilities.connected_mcp.iter_mut());
    for board in &mut context.user_context.recent_boards {
        fields.push(&mut board.title);
        if let Some(text) = board.description.as_mut() {
            fields.push(text);
        }
    }
    fields.push(&mut context.user_context.owner_guidelines);
    let Some((index, length)) = fields
        .iter()
        .enumerate()
        .filter(|(_, field)| !field.is_empty())
        .map(|(index, field)| (index, field.chars().count()))
        .max_by_key(|(_, length)| *length)
    else {
        return false;
    };
    let keep = length.saturating_sub(BUDGET_TRIM_STEP);
    *fields[index] = fields[index].chars().take(keep).collect();
    true
}

/// Returns the static fallback suggestions in one language.
fn fallback_suggestions(locale: Locale) -> Vec<String> {
    locale.fallback().into_iter().map(str::to_owned).collect()
}

/// Parses and strictly validates one Model reply, returning its three
/// suggestions only when every rule holds.
fn validate_suggestions(output: &str, rules: &ValidationRules) -> Option<Vec<String>> {
    let parsed: Vec<String> = serde_json::from_str(output.trim()).ok()?;
    if parsed.len() != SUGGESTION_COUNT {
        return None;
    }
    let mut suggestions = Vec::with_capacity(SUGGESTION_COUNT);
    let mut seen = Vec::with_capacity(SUGGESTION_COUNT);
    for (index, suggestion) in parsed.into_iter().enumerate() {
        let trimmed = suggestion.trim();
        if trimmed.is_empty()
            || trimmed.contains(['\n', '\r'])
            || !valid_suggestion(trimmed, rules)
            || !covers_role(trimmed, SUGGESTION_ROLES[index], rules)
            || seen.contains(&trimmed.to_lowercase())
        {
            return None;
        }
        seen.push(trimmed.to_lowercase());
        suggestions.push(trimmed.to_owned());
    }
    Some(suggestions)
}

/// Whether one trimmed suggestion obeys the length, language, and forbidden
/// term rules for the context.
fn valid_suggestion(suggestion: &str, rules: &ValidationRules) -> bool {
    let length_ok = match rules.locale {
        Locale::Zh => {
            let length = suggestion.chars().count();
            (12..=26).contains(&length) && suggestion.chars().any(is_cjk)
        }
        Locale::En => {
            let words = suggestion.split_whitespace().count();
            (6..=14).contains(&words) && suggestion.chars().any(|ch| ch.is_ascii_alphabetic())
        }
    };
    if !length_ok || suggestion.contains(['!', '！', '?', '？']) {
        return false;
    }
    if !starts_with_imperative(suggestion, rules.locale) {
        return false;
    }
    if contains_jargon(suggestion) || promotes_new_bot(suggestion) {
        return false;
    }
    if rules.solo_local && mentions_human_collaboration(suggestion) {
        return false;
    }
    if !rules.has_screen && mentions_screen(suggestion) {
        return false;
    }
    if !rules.reads_images && mentions_image(suggestion) {
        return false;
    }
    if !rules.has_extensions() && mentions_extension(suggestion) {
        return false;
    }
    if !rules.has_mcp && mentions_connection(suggestion) {
        return false;
    }
    if !rules.has_local_computer() && mentions_local_machine(suggestion) {
        return false;
    }
    if rules.computer_kind.is_none() && mentions_computer(suggestion) {
        return false;
    }
    true
}

/// What job one of the three suggestions must do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SuggestionRole {
    /// The most immediately useful next step in the current Bot's work.
    CurrentWork,
    /// One thing this Bot can actually do in its current setup.
    Capability,
    /// A way to keep working over time.
    Ongoing,
}

/// The jobs of the three suggestions, in the order the prompt asks for them.
const SUGGESTION_ROLES: [SuggestionRole; SUGGESTION_COUNT] = [
    SuggestionRole::CurrentWork,
    SuggestionRole::Capability,
    SuggestionRole::Ongoing,
];

/// Whether one suggestion covers the job of the position it fills.
///
/// The check is lexical and deterministic: it proves orientation, not deep
/// intent. The first suggestion may also ground itself in a token of the
/// Bot's name or a recent Board title. The prompt asks for the same three
/// jobs, so an on-spec reply normally passes; an unusual paraphrase falls
/// back to the static copy instead of reaching the reader off-spec.
fn covers_role(suggestion: &str, role: SuggestionRole, rules: &ValidationRules) -> bool {
    match role {
        SuggestionRole::CurrentWork => {
            matches_markers(
                suggestion,
                rules.locale,
                CURRENT_WORK_EN_WORDS,
                CURRENT_WORK_EN_PHRASES,
                CURRENT_WORK_ZH_MARKERS,
            ) || mentions_grounded_term(suggestion, rules)
        }
        SuggestionRole::Capability => matches_markers(
            suggestion,
            rules.locale,
            CAPABILITY_EN_WORDS,
            CAPABILITY_EN_PHRASES,
            CAPABILITY_ZH_MARKERS,
        ),
        SuggestionRole::Ongoing => matches_markers(
            suggestion,
            rules.locale,
            ONGOING_EN_WORDS,
            ONGOING_EN_PHRASES,
            ONGOING_ZH_MARKERS,
        ),
    }
}

/// Whether a suggestion uses any English word, English phrase, or Chinese
/// marker for one role.
fn matches_markers(
    suggestion: &str,
    locale: Locale,
    en_words: &[&str],
    en_phrases: &[&str],
    zh_markers: &[&str],
) -> bool {
    match locale {
        Locale::En => {
            let words = ascii_words(suggestion);
            let lower = suggestion.to_lowercase();
            words.iter().any(|word| en_words.contains(&word.as_str()))
                || en_phrases.iter().any(|phrase| lower.contains(phrase))
        }
        Locale::Zh => zh_markers.iter().any(|marker| suggestion.contains(marker)),
    }
}

/// Whether a suggestion names a Latin word or Han run from the Bot's name or
/// one of the recent Board titles.
fn mentions_grounded_term(suggestion: &str, rules: &ValidationRules) -> bool {
    if rules.grounded_terms.is_empty() {
        return false;
    }
    let words = ascii_words(suggestion);
    let lower = suggestion.to_lowercase();
    rules.grounded_terms.iter().any(|term| {
        if term.is_ascii() {
            words.contains(term)
        } else {
            lower.contains(term.as_str())
        }
    })
}

/// Whether one suggestion opens like an instruction in its language.
fn starts_with_imperative(suggestion: &str, locale: Locale) -> bool {
    match locale {
        Locale::En => {
            let words = ascii_words(suggestion);
            let mut words = words.iter();
            let Some(first) = words.next() else {
                return false;
            };
            // "Please ..." is an ordinary imperative lead; the verb after it
            // still decides.
            let verb = if first.as_str() == "please" {
                words.next()
            } else {
                Some(first)
            };
            verb.is_some_and(|verb| EN_IMPERATIVE_VERBS.contains(&verb.as_str()))
        }
        Locale::Zh => {
            !ZH_NON_IMPERATIVE_PREFIXES
                .iter()
                .any(|prefix| suggestion.starts_with(prefix))
                && ZH_IMPERATIVE_PREFIXES
                    .iter()
                    .any(|prefix| suggestion.starts_with(prefix))
        }
    }
}

/// English imperative verbs accepted at the start of a suggestion.
const EN_IMPERATIVE_VERBS: &[&str] = &[
    "add",
    "analyse",
    "analyze",
    "archive",
    "arrange",
    "ask",
    "audit",
    "book",
    "brainstorm",
    "break",
    "bring",
    "build",
    "buy",
    "capture",
    "check",
    "choose",
    "clean",
    "clear",
    "collect",
    "compare",
    "compile",
    "complete",
    "confirm",
    "contact",
    "convert",
    "copy",
    "create",
    "debug",
    "deliver",
    "dig",
    "divide",
    "document",
    "draft",
    "escalate",
    "explain",
    "explore",
    "export",
    "find",
    "finish",
    "fix",
    "flag",
    "focus",
    "follow",
    "gather",
    "get",
    "give",
    "go",
    "group",
    "guide",
    "handle",
    "help",
    "identify",
    "import",
    "inspect",
    "invite",
    "keep",
    "label",
    "list",
    "log",
    "look",
    "maintain",
    "make",
    "map",
    "monitor",
    "move",
    "note",
    "open",
    "order",
    "organise",
    "organize",
    "outline",
    "pause",
    "photograph",
    "pick",
    "plan",
    "prepare",
    "print",
    "prioritise",
    "prioritize",
    "propose",
    "put",
    "rank",
    "read",
    "reach",
    "recommend",
    "record",
    "refresh",
    "remind",
    "rename",
    "repeat",
    "reply",
    "request",
    "resolve",
    "respond",
    "review",
    "run",
    "save",
    "scan",
    "schedule",
    "screenshot",
    "send",
    "set",
    "share",
    "show",
    "sketch",
    "sort",
    "split",
    "start",
    "stop",
    "suggest",
    "summarise",
    "summarize",
    "surface",
    "sync",
    "tag",
    "take",
    "teach",
    "tell",
    "test",
    "tidy",
    "track",
    "translate",
    "triage",
    "turn",
    "update",
    "use",
    "verify",
    "walk",
    "watch",
    "write",
];

/// Chinese imperative leads accepted at the start of a suggestion.
const ZH_IMPERATIVE_PREFIXES: &[&str] = &[
    "帮我", "帮", "告诉", "给我", "为我", "替我", "把", "请", "让", "用", "打开", "整理", "安排",
    "列出", "检查", "看看", "查看", "查", "读", "写", "做", "计划", "拆分", "跟进", "提醒", "设置",
    "准备", "总结", "梳理", "规划", "对比", "分析", "找出", "挑出", "理清", "生成", "制定", "清空",
    "归档", "记录", "保存", "翻译", "解释", "推荐", "说说", "讲讲", "列", "排", "挑", "选", "找",
    "想", "改", "修", "统计", "汇总", "查询", "搜索", "搜", "分类", "排序", "跟踪", "追踪", "盯",
    "通知", "叫我", "先", "带我", "陪我", "教我",
];

/// Chinese leads that mark a question, wish, or filler rather than an
/// instruction. They are checked before the imperative list.
const ZH_NON_IMPERATIVE_PREFIXES: &[&str] = &[
    "我",
    "你",
    "他",
    "她",
    "它",
    "我们",
    "你们",
    "他们",
    "能不能",
    "可不可以",
    "为什么",
    "怎么",
    "如何",
    "是否",
    "要不要",
    "请问",
    "有没有",
    "是不是",
    "应该",
    "可以",
    "需要",
    "希望",
    "想要",
];

/// English words that tie the first suggestion to today's work or delivery.
const CURRENT_WORK_EN_WORDS: &[&str] = &[
    "today",
    "tonight",
    "finish",
    "complete",
    "urgent",
    "priority",
    "prioritize",
    "prioritise",
    "pick",
    "sort",
    "start",
    "focus",
    "deliver",
    "deadline",
    "due",
    "task",
    "tasks",
    "checklist",
    "review",
    "prepare",
    "plan",
    "agenda",
    "first",
    "next",
    "current",
    "important",
    "handle",
    "triage",
];

/// English phrases that tie the first suggestion to today's work or delivery.
const CURRENT_WORK_EN_PHRASES: &[&str] = &[
    "one thing",
    "most important",
    "next step",
    "right away",
    "to-do",
    "this morning",
    "this afternoon",
    "first thing",
];

/// Chinese markers that tie the first suggestion to today's work or delivery.
const CURRENT_WORK_ZH_MARKERS: &[&str] = &[
    "今天",
    "今晚",
    "上午",
    "下午",
    "最该",
    "先做",
    "优先",
    "要紧",
    "当务",
    "第一步",
    "眼前",
    "眼下",
    "接下来",
    "理清",
    "发布",
    "交付",
    "任务",
    "清单",
    "待办",
    "事项",
    "重点",
    "完成",
    "收尾",
    "推进",
    "当前",
    "目前",
    "手头",
    "首要",
    "最先",
    "马上",
    "截止",
];

/// English words that name a capability this Bot can offer.
const CAPABILITY_EN_WORDS: &[&str] = &[
    "computer",
    "computers",
    "pc",
    "file",
    "files",
    "folder",
    "folders",
    "desktop",
    "screen",
    "screens",
    "screenshot",
    "screenshots",
    "image",
    "images",
    "photo",
    "photos",
    "picture",
    "pictures",
    "plugin",
    "plugins",
    "extension",
    "extensions",
    "tool",
    "tools",
    "browser",
    "capable",
    "capability",
    "capabilities",
    "ability",
    "abilities",
    "strength",
    "strengths",
];

/// English phrases that ask what the Bot can do in its current setup.
const CAPABILITY_EN_PHRASES: &[&str] = &[
    "what you can do",
    "what can you do",
    "what you can",
    "what you're good at",
    "what you are good at",
    "good at",
    "best at",
    "best for",
    "able to",
    "can do",
    "can help",
    "how you can help",
    "your strengths",
    "your abilities",
    "your capabilities",
    "what you are able",
    "what you're able",
];

/// Chinese markers that name a capability this Bot can offer.
const CAPABILITY_ZH_MARKERS: &[&str] = &[
    "电脑",
    "文件",
    "文件夹",
    "桌面",
    "屏幕",
    "截屏",
    "截图",
    "图片",
    "照片",
    "图像",
    "插件",
    "工具",
    "浏览器",
    "能力",
    "擅长",
    "拿手",
    "本事",
    "能做什么",
    "能帮上忙",
    "能帮",
    "能做",
    "能处理",
    "能完成",
    "能为你",
    "你会",
    "连接的",
    "外部工具",
];

/// English words that tie the third suggestion to ongoing work, follow-up,
/// or a repeating rhythm.
const ONGOING_EN_WORDS: &[&str] = &[
    "schedule",
    "scheduled",
    "scheduling",
    "remind",
    "reminds",
    "reminder",
    "reminders",
    "recurring",
    "recur",
    "repeat",
    "repeating",
    "daily",
    "weekly",
    "monthly",
    "yearly",
    "routine",
    "ongoing",
    "track",
    "tracking",
    "monitor",
    "monitoring",
    "watch",
    "watching",
    "steps",
    "step",
    "week",
    "weeks",
    "progress",
    "regular",
    "regularly",
    "standing",
    "every",
];

/// English phrases that tie the third suggestion to ongoing work, follow-up,
/// or a repeating rhythm.
const ONGOING_EN_PHRASES: &[&str] = &[
    "follow up",
    "follow-up",
    "check in",
    "check-in",
    "break down",
    "break it down",
    "over time",
    "long term",
    "long-term",
    "every day",
    "each day",
    "every week",
    "each week",
    "every morning",
    "plan ahead",
    "keep track",
    "stay on top",
    "set up a reminder",
    "step by step",
    "day by day",
];

/// Chinese markers that tie the third suggestion to ongoing work, follow-up,
/// or a repeating rhythm.
const ONGOING_ZH_MARKERS: &[&str] = &[
    "跟进", "提醒", "定时", "定期", "每天", "每日", "每周", "每月", "周期", "持续", "长期", "常常",
    "时常", "日常", "后续", "追踪", "跟踪", "进度", "循环", "重复", "按时", "排成", "步骤", "分步",
    "本周", "这周", "下周", "计划", "规划", "保持", "每隔", "随时", "常在", "盯",
];

/// ASCII words of one suggestion, lowercased and split on non-letters.
fn ascii_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Whether one suggestion uses product-internal vocabulary.
fn contains_jargon(suggestion: &str) -> bool {
    const JARGON_WORDS: &[&str] = &[
        "space",
        "spaces",
        "workspace",
        "workspaces",
        "mcp",
        "skill",
        "skills",
        "subagent",
        "subagents",
        "board",
        "boards",
        "token",
        "tokens",
        "agent",
        "agents",
        "ssh",
    ];
    const JARGON_CJK: &[&str] = &["空间", "工作区", "技能", "子代理", "看板", "令牌", "智能体"];
    ascii_words(suggestion)
        .iter()
        .any(|word| JARGON_WORDS.contains(&word.as_str()))
        || JARGON_CJK.iter().any(|term| suggestion.contains(term))
}

/// Whether one suggestion asks for another Bot, assistant, or helper.
fn promotes_new_bot(suggestion: &str) -> bool {
    const BOT_NOUNS: &[&str] = &[
        "bot",
        "bots",
        "assistant",
        "assistants",
        "agent",
        "agents",
        "helper",
        "helpers",
    ];
    const CREATION_WORDS: &[&str] = &[
        "create", "creates", "creating", "created", "make", "makes", "making", "build", "builds",
        "building", "add", "adds", "adding", "spawn", "spawns", "spawning", "start", "starts",
        "starting", "setup", "hire", "hires", "invite", "invites", "recruit",
    ];
    const MODIFIER_WORDS: &[&str] = &[
        "new",
        "another",
        "second",
        "extra",
        "additional",
        "separate",
        "other",
    ];
    let lower = suggestion.to_lowercase();
    let words = ascii_words(suggestion);
    let names_bot = words.iter().any(|word| BOT_NOUNS.contains(&word.as_str()))
        || lower.contains("机器人")
        || lower.contains("助手")
        || lower.contains("助理")
        || lower.contains("智能体");
    if !names_bot {
        return false;
    }
    if words.iter().any(|word| {
        CREATION_WORDS.contains(&word.as_str()) || MODIFIER_WORDS.contains(&word.as_str())
    }) || lower.contains("set up")
        || lower.contains("spin up")
    {
        return true;
    }
    const CJK_TRIGGERS: &[&str] = &[
        "创建",
        "新建",
        "建一个",
        "建个",
        "建新",
        "再建",
        "增加",
        "添加",
        "新增",
        "另建",
        "另加",
        "搭一个",
        "搭个",
        "第二个",
        "另一个",
        "再一个",
        "多一个",
        "请一个",
        "找一个",
        "推荐一个",
        "新的",
        "新bot",
        "新 bot",
        "新助手",
        "新助理",
        "新机器人",
        "新智能体",
    ];
    CJK_TRIGGERS.iter().any(|trigger| lower.contains(trigger))
}

/// Whether one suggestion invites other people to collaborate.
fn mentions_human_collaboration(suggestion: &str) -> bool {
    const WORDS: &[&str] = &[
        "team",
        "teams",
        "teammate",
        "teammates",
        "colleague",
        "colleagues",
        "collaborate",
        "collaborates",
        "collaborating",
        "collaboration",
        "collaborator",
        "collaborators",
        "coworker",
        "coworkers",
        "invite",
        "invites",
        "invited",
        "inviting",
        "everyone",
        "others",
    ];
    const CJK: &[&str] = &[
        "同事", "团队", "协作", "合作", "邀请", "成员", "大家", "多人", "他人", "伙伴", "队友",
    ];
    ascii_words(suggestion)
        .iter()
        .any(|word| WORDS.contains(&word.as_str()))
        || CJK.iter().any(|term| suggestion.contains(term))
}

/// Whether one suggestion needs a screen capability.
fn mentions_screen(suggestion: &str) -> bool {
    const WORDS: &[&str] = &["screen", "screens", "screenshot", "screenshots"];
    const CJK: &[&str] = &["屏幕", "截屏", "截图", "录屏", "显示器"];
    ascii_words(suggestion)
        .iter()
        .any(|word| WORDS.contains(&word.as_str()))
        || CJK.iter().any(|term| suggestion.contains(term))
}

/// Whether one suggestion needs image reading.
fn mentions_image(suggestion: &str) -> bool {
    const WORDS: &[&str] = &[
        "image",
        "images",
        "photo",
        "photos",
        "picture",
        "pictures",
        "screenshot",
        "screenshots",
    ];
    const CJK: &[&str] = &["图片", "照片", "图像", "截图", "读图", "看图", "相册"];
    ascii_words(suggestion)
        .iter()
        .any(|word| WORDS.contains(&word.as_str()))
        || CJK.iter().any(|term| suggestion.contains(term))
}

/// Whether one suggestion names an installed plugin or Skill.
fn mentions_extension(suggestion: &str) -> bool {
    const WORDS: &[&str] = &[
        "plugin",
        "plugins",
        "skill",
        "skills",
        "extension",
        "extensions",
    ];
    const CJK: &[&str] = &["插件", "技能", "扩展"];
    ascii_words(suggestion)
        .iter()
        .any(|word| WORDS.contains(&word.as_str()))
        || CJK.iter().any(|term| suggestion.contains(term))
}

/// Whether one suggestion names a connected external tool or service.
fn mentions_connection(suggestion: &str) -> bool {
    let lower = suggestion.to_lowercase();
    const PHRASES: &[&str] = &[
        "connected tool",
        "connected tools",
        "connected service",
        "connected services",
        "external tool",
        "external tools",
        "external service",
        "external services",
    ];
    const CJK: &[&str] = &[
        "连接的工具",
        "已连接的工具",
        "连接的服务",
        "已连接",
        "外部工具",
        "外部服务",
        "第三方服务",
    ];
    PHRASES.iter().any(|phrase| lower.contains(phrase))
        || CJK.iter().any(|term| suggestion.contains(term))
}

/// Whether one suggestion claims the caller's own local machine.
fn mentions_local_machine(suggestion: &str) -> bool {
    let lower = suggestion.to_lowercase();
    const PHRASES: &[&str] = &[
        "local computer",
        "this computer",
        "my computer",
        "your computer",
        "this machine",
        "my machine",
        "your machine",
        "this pc",
        "my pc",
    ];
    const CJK: &[&str] = &[
        "本机",
        "本地电脑",
        "本地机器",
        "这台电脑",
        "我的电脑",
        "你的电脑",
        "这台机器",
    ];
    PHRASES.iter().any(|phrase| lower.contains(phrase))
        || CJK.iter().any(|term| suggestion.contains(term))
}

/// Whether one suggestion names a computer, file, or folder at all.
fn mentions_computer(suggestion: &str) -> bool {
    const WORDS: &[&str] = &[
        "computer",
        "computers",
        "pc",
        "file",
        "files",
        "folder",
        "folders",
        "desktop",
    ];
    const CJK: &[&str] = &["电脑", "文件", "文件夹", "桌面"];
    ascii_words(suggestion)
        .iter()
        .any(|word| WORDS.contains(&word.as_str()))
        || CJK.iter().any(|term| suggestion.contains(term))
}

/// Whether a scalar is a Han ideograph.
fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(locale: Locale) -> ValidationRules {
        ValidationRules {
            locale,
            solo_local: false,
            computer_kind: Some("local".to_owned()),
            has_screen: true,
            reads_images: true,
            has_skills: true,
            has_mcp: true,
            grounded_terms: Vec::new(),
        }
    }

    fn valid_en() -> &'static str {
        r#"["Help me finish today's top task.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#
    }

    #[test]
    fn fallback_copy_obeys_every_answer_rule_in_both_languages() {
        for locale in [Locale::Zh, Locale::En] {
            let suggestions = fallback_suggestions(locale);
            assert_eq!(suggestions.len(), SUGGESTION_COUNT);
            let serialized = serde_json::to_string(&suggestions).unwrap();
            let validated =
                validate_suggestions(&serialized, &rules(locale)).expect("fallback is valid");
            assert_eq!(validated, suggestions);
            for suggestion in suggestions {
                assert!(
                    !suggestion.contains(['!', '！']),
                    "the copy carries no exclamation mark"
                );
            }
        }
    }

    #[test]
    fn validation_accepts_three_distinct_on_spec_suggestions() {
        let validated = validate_suggestions(valid_en(), &rules(Locale::En)).expect("valid");
        assert_eq!(validated.len(), 3);
        assert_eq!(validated[0], "Help me finish today's top task.");
    }

    #[test]
    fn validation_requires_an_imperative_start_in_each_language() {
        // A statement that names today's work but does not open with a verb is
        // rejected even though its role markers and length are fine.
        assert_eq!(
            validate_suggestions(
                r#"["Today's top task needs finishing first.","Tell me what you can do best for me now.","Break this week into steps and follow up."]"#,
                &rules(Locale::En)
            ),
            None,
            "a statement without an imperative verb start is off-spec"
        );
        // A question is rejected by its leading auxiliary and question mark.
        assert_eq!(
            validate_suggestions(
                r#"["Can you finish today's top task?","Tell me what you can do best for me now.","Break this week into steps and follow up."]"#,
                &rules(Locale::En)
            ),
            None
        );
        // "Please" is an ordinary imperative lead when a verb follows it.
        assert!(
            validate_suggestions(
                r#"["Please help me finish today's top task.","Tell me what you can do best for me now.","Break this week into steps and follow up."]"#,
                &rules(Locale::En)
            )
            .is_some()
        );
        // The Chinese copy starts with a wish word and a question word; both
        // stay outside the imperative leads even though the rest is on spec.
        for reply in [
            r#"["我想理清今天最该先做的一件事","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#,
            r#"["能不能帮我理清今天最该先做的事","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#,
        ] {
            assert_eq!(
                validate_suggestions(reply, &rules(Locale::Zh)),
                None,
                "a Chinese wish or question lead is rejected"
            );
        }
    }

    #[test]
    fn validation_requires_each_suggestion_to_cover_its_assigned_job_in_order() {
        // The capability job moved into the first slot, the current-work job
        // into the second: the order is part of the contract.
        assert_eq!(
            validate_suggestions(
                r#"["Tell me what you can do best for me now.","Help me finish today's top task.","Set a weekly check-in for this work."]"#,
                &rules(Locale::En)
            ),
            None,
            "the first suggestion must cover current work"
        );
        // The second suggestion has no capability cue.
        assert_eq!(
            validate_suggestions(
                r#"["Help me finish today's top task.","Set a weekly check-in for this work.","Use my computer to tidy the files."]"#,
                &rules(Locale::En)
            ),
            None,
            "the second suggestion must name a capability or ask what it can do"
        );
        // The third suggestion has no ongoing, repeating, or follow-up cue.
        assert_eq!(
            validate_suggestions(
                r#"["Help me finish today's top task.","Use my computer to tidy the files.","Tell me what you can do best for me now."]"#,
                &rules(Locale::En)
            ),
            None,
            "the third suggestion must cover ongoing work"
        );
        assert_eq!(
            validate_suggestions(
                r#"["告诉我你现在最能帮上忙的事","帮我理清今天最该先做的一件事","把本周要做的事排成几步按时跟进"]"#,
                &rules(Locale::Zh)
            ),
            None,
            "the three Chinese jobs are checked in order too"
        );
        assert_eq!(
            validate_suggestions(
                r#"["帮我理清今天最该先做的一件事","告诉我你现在最能帮上忙的事","Help me finish today's top task."]"#,
                &rules(Locale::Zh)
            ),
            None,
            "the third Chinese suggestion needs an ongoing cue"
        );
    }

    #[test]
    fn the_first_suggestion_may_ground_itself_in_the_bot_or_a_recent_board() {
        let mut grounded = rules(Locale::En);
        grounded.grounded_terms = vec!["launch".to_owned()];
        assert!(
            validate_suggestions(
                r#"["Help me draft the launch note.","Tell me what you can do best for me now.","Break this week into steps and follow up."]"#,
                &grounded
            )
            .is_some(),
            "a token from the Bot name or a recent Board title grounds the first job"
        );
        let mut chinese = rules(Locale::Zh);
        chinese.grounded_terms = vec!["客户发布".to_owned()];
        assert!(
            validate_suggestions(
                r#"["帮我顺手整理客户发布的资料","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#,
                &chinese
            )
            .is_some(),
            "the Chinese grounding path works on a Han run"
        );
        let terms = grounding_terms("Launch Bot", ["Q4 Release", "客户发布计划"]);
        assert!(terms.iter().any(|term| term == "launch"));
        assert!(terms.iter().any(|term| term == "release"));
        assert!(terms.iter().any(|term| term == "客户发布计划"));
        assert!(
            !terms.iter().any(|term| term == "bot"),
            "generic words are not grounding tokens"
        );
    }

    #[test]
    fn validation_rejects_bad_json_count_and_duplicates() {
        assert_eq!(validate_suggestions("not json", &rules(Locale::En)), None);
        assert_eq!(
            validate_suggestions(
                r#"["Help me plan the week ahead.","Use my computer to tidy the files."]"#,
                &rules(Locale::En)
            ),
            None,
            "exactly three suggestions are required"
        );
        assert_eq!(
            validate_suggestions(
                r#"["Help me plan the week ahead.","Help me plan the week ahead.","Set a weekly check-in for this work."]"#,
                &rules(Locale::En)
            ),
            None,
            "duplicates are rejected"
        );
    }

    #[test]
    fn validation_rejects_length_language_and_exclamation_violations() {
        // Too few English words.
        assert_eq!(
            validate_suggestions(
                r#"["Plan my week.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
                &rules(Locale::En)
            ),
            None
        );
        // Too many English words.
        assert_eq!(
            validate_suggestions(
                r#"["Help me plan the whole week ahead in clear small steps that fit my goals.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
                &rules(Locale::En)
            ),
            None
        );
        // An exclamation mark is always rejected.
        assert_eq!(
            validate_suggestions(
                r#"["Help me plan the week ahead!","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
                &rules(Locale::En)
            ),
            None
        );
        // A Chinese reply in the English locale and an English reply in the
        // Chinese locale both fail the language check.
        assert_eq!(
            validate_suggestions(
                r#"["帮我理清今天最该先做的一件事","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#,
                &rules(Locale::En)
            ),
            None
        );
        assert_eq!(validate_suggestions(valid_en(), &rules(Locale::Zh)), None);
        // Chinese suggestions must be 12 to 26 characters.
        assert_eq!(
            validate_suggestions(
                r#"["帮我理清今天的事","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#,
                &rules(Locale::Zh)
            ),
            None
        );
    }

    #[test]
    fn validation_rejects_internal_jargon_and_new_bot_promises() {
        for jargon in [
            "Space",
            "MCP",
            "Skill",
            "Workspace",
            "Subagent",
            "Board",
            "Token",
            "Agent",
            "SSH",
        ] {
            let reply = serde_json::to_string(&[
                format!("Use {jargon} to finish today's top task."),
                "Use my computer to tidy the files.".to_owned(),
                "Set a weekly check-in for this work.".to_owned(),
            ])
            .unwrap();
            assert_eq!(
                validate_suggestions(&reply, &rules(Locale::En)),
                None,
                "{jargon} is jargon"
            );
        }
        for reply in [
            r#"["Create a research assistant for today's top task.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
            r#"["Make another helper to finish today's top task.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
        ] {
            assert_eq!(
                validate_suggestions(reply, &rules(Locale::En)),
                None,
                "new Bot inducement is rejected"
            );
        }
        assert_eq!(
            validate_suggestions(
                r#"["帮我创建一个查资料的 Bot 处理今天的事","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#,
                &rules(Locale::Zh)
            ),
            None,
            "the retired Chinese new-Bot prompt is rejected"
        );
    }

    #[test]
    fn validation_rejects_collaboration_when_solo_local_and_unavailable_capabilities() {
        let collaboration = r#"["Help me finish today's top task.","Invite a colleague to use my computer with me.","Set a weekly check-in for this work."]"#;
        assert!(validate_suggestions(collaboration, &rules(Locale::En)).is_some());
        let mut solo = rules(Locale::En);
        solo.solo_local = true;
        assert_eq!(validate_suggestions(collaboration, &solo), None);
        let chinese = r#"["帮我理清今天最该先做的一件事","帮我在电脑上和同事一起整理","把本周要做的事排成几步按时跟进"]"#;
        let mut chinese_solo = rules(Locale::Zh);
        chinese_solo.solo_local = true;
        assert_eq!(
            validate_suggestions(chinese, &chinese_solo),
            None,
            "the collaboration check applies to the Chinese copy too"
        );

        // No screen: screen and screenshot suggestions fail.
        let mut no_screen = rules(Locale::En);
        no_screen.has_screen = false;
        assert_eq!(
            validate_suggestions(
                r#"["Help me finish today's top task.","Take a screenshot of my screen for me.","Set a weekly check-in for this work."]"#,
                &no_screen
            ),
            None
        );

        // No image reading: photo and screenshot suggestions fail.
        let mut no_images = rules(Locale::En);
        no_images.reads_images = false;
        assert_eq!(
            validate_suggestions(
                r#"["Help me finish today's top task.","Read the images in my folder for me.","Set a weekly check-in for this work."]"#,
                &no_images
            ),
            None
        );

        // No extensions: plugin suggestions fail.
        let mut no_extensions = rules(Locale::En);
        no_extensions.has_skills = false;
        no_extensions.has_mcp = false;
        assert_eq!(
            validate_suggestions(
                r#"["Help me finish today's top task.","Use your plugins to plan the week ahead.","Set a weekly check-in for this work."]"#,
                &no_extensions
            ),
            None
        );

        // No connected MCP: connected-tool suggestions fail.
        let mut no_mcp = rules(Locale::En);
        no_mcp.has_mcp = false;
        assert_eq!(
            validate_suggestions(
                r#"["Help me finish today's top task.","Use your connected tools to plan the week ahead.","Set a weekly check-in for this work."]"#,
                &no_mcp
            ),
            None
        );

        // A non-local Computer cannot be called the caller's local machine.
        let mut hosted = rules(Locale::En);
        hosted.computer_kind = Some("hosted".to_owned());
        assert_eq!(
            validate_suggestions(
                r#"["Help me finish today's top task.","Use this computer to tidy the files for me.","Set a weekly check-in for this work."]"#,
                &hosted
            ),
            None
        );

        // No Computer at all: computer and file suggestions fail.
        let mut no_computer = rules(Locale::En);
        no_computer.computer_kind = None;
        assert_eq!(
            validate_suggestions(
                r#"["Help me finish today's top task.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
                &no_computer
            ),
            None
        );
    }

    #[test]
    fn context_budget_keeps_the_estimate_under_five_hundred_tokens() {
        let mut context = SuggestionContext {
            locale: "zh",
            solo_local: false,
            bot: BotContext {
                is_primary: true,
                name: "主助手".to_owned(),
                description: Some("描".repeat(500)),
                working_instructions: Some("令".repeat(500)),
            },
            capabilities: CapabilityContext {
                computer_kind: Some("local".to_owned()),
                has_screen: true,
                reads_images: true,
                enabled_skills: (0..MAX_SKILL_NAMES)
                    .map(|index| format!("技能{index} {}", "x".repeat(60)))
                    .collect(),
                connected_mcp: (0..MAX_MCP_NAMES)
                    .map(|index| format!("服务{index} {}", "y".repeat(60)))
                    .collect(),
            },
            user_context: UserContext {
                recent_boards: (0..MAX_RECENT_BOARDS)
                    .map(|index| BoardContext {
                        title: format!("看板{index} {}", "标".repeat(80)),
                        description: Some("述".repeat(160)),
                    })
                    .collect(),
                owner_guidelines: "规".repeat(300),
            },
        };
        let input = serialize_within_budget(&mut context).unwrap();
        assert!(
            estimate_tokens(&input) <= MAX_CONTEXT_TOKENS,
            "the context input stays within the 500-token budget: {} tokens",
            estimate_tokens(&input)
        );
        // The per-field bounds hold even before the global budget trims.
        assert!(
            context
                .bot
                .description
                .as_deref()
                .is_some_and(|text| text.chars().count() <= 500)
        );
        assert!(context.user_context.owner_guidelines.chars().count() <= 300);
    }

    #[test]
    fn cached_answers_expire_at_the_ttl_boundary() {
        let cache = SuggestionCache::new();
        let account = Id::new();
        let fingerprint = [1_u8; 32];
        let inserted = Instant::now();
        cache.insert_at(account, fingerprint, vec!["one".to_owned()], inserted);
        assert_eq!(
            cache.get_at(account, fingerprint, inserted),
            Some(vec!["one".to_owned()])
        );
        let just_before = inserted + CACHE_TTL - Duration::from_millis(1);
        assert_eq!(
            cache.get_at(account, fingerprint, just_before),
            Some(vec!["one".to_owned()])
        );
        // At the TTL boundary the entry expires and is dropped from the cache.
        let at_expiry = inserted + CACHE_TTL;
        assert_eq!(cache.get_at(account, fingerprint, at_expiry), None);
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn cache_isolates_accounts_and_context_fingerprints() {
        let cache = SuggestionCache::new();
        let account = Id::new();
        let other = Id::new();
        let first = [1_u8; 32];
        let second = [2_u8; 32];
        let now = Instant::now();
        cache.insert_at(account, first, vec!["mine".to_owned()], now);
        assert_eq!(
            cache.get_at(account, first, now),
            Some(vec!["mine".to_owned()])
        );
        assert_eq!(
            cache.get_at(other, first, now),
            None,
            "another Account never reads this answer"
        );
        assert_eq!(
            cache.get_at(account, second, now),
            None,
            "a different context fingerprint never reads this answer"
        );
        cache.insert_at(other, first, vec!["theirs".to_owned()], now);
        assert_eq!(
            cache.get_at(account, first, now),
            Some(vec!["mine".to_owned()])
        );
        assert_eq!(
            cache.get_at(other, first, now),
            Some(vec!["theirs".to_owned()])
        );
    }

    #[test]
    fn cache_bounds_answers_and_evicts_the_soonest_expiring() {
        let cache = SuggestionCache::new();
        let account = Id::new();
        let start = Instant::now();
        let fingerprint = |index: usize| {
            let mut fingerprint = [0_u8; 32];
            fingerprint[..8].copy_from_slice(&(index as u64).to_be_bytes());
            fingerprint
        };
        for index in 0..CACHE_CAPACITY {
            cache.insert_at(
                account,
                fingerprint(index),
                vec![format!("answer-{index}")],
                start + Duration::from_secs(index as u64),
            );
        }
        assert_eq!(cache.len(), CACHE_CAPACITY);

        // One more answer evicts the entry closest to expiring, not a fresh one.
        let latest = start + Duration::from_secs(CACHE_CAPACITY as u64);
        cache.insert_at(
            account,
            fingerprint(CACHE_CAPACITY),
            vec!["fresh".to_owned()],
            latest,
        );
        assert_eq!(cache.len(), CACHE_CAPACITY);
        assert_eq!(cache.get_at(account, fingerprint(0), latest), None);
        assert_eq!(
            cache.get_at(account, fingerprint(CACHE_CAPACITY), latest),
            Some(vec!["fresh".to_owned()])
        );
        assert_eq!(
            cache.get_at(account, fingerprint(CACHE_CAPACITY - 1), latest),
            Some(vec![format!("answer-{}", CACHE_CAPACITY - 1)])
        );

        // Expired entries are purged before capacity is checked.
        let after_ttl =
            start + CACHE_TTL + Duration::from_secs(CACHE_CAPACITY as u64) + Duration::from_secs(1);
        cache.insert_at(
            account,
            fingerprint(500),
            vec!["after".to_owned()],
            after_ttl,
        );
        assert_eq!(cache.len(), 1);
        assert_eq!(
            cache.get_at(account, fingerprint(500), after_ttl),
            Some(vec!["after".to_owned()])
        );
    }
}
