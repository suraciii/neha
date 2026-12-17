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
//! refined static suggestions instead.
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
enum Locale {
    /// Simplified Chinese.
    Zh,
    /// English.
    En,
}

impl Locale {
    /// Normalizes the requested locale tag; an unknown or absent tag reads as
    /// English, the client's own default.
    fn parse(value: Option<&str>) -> Self {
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
    const fn as_str(self) -> &'static str {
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
    fn rules(&self) -> ValidationRules<'_> {
        let capabilities = &self.capabilities;
        ValidationRules {
            locale: match self.locale {
                "zh" => Locale::Zh,
                _ => Locale::En,
            },
            solo_local: self.solo_local,
            computer_kind: capabilities.computer_kind.as_deref(),
            has_screen: capabilities.has_screen,
            reads_images: capabilities.reads_images,
            has_skills: !capabilities.enabled_skills.is_empty(),
            has_mcp: !capabilities.connected_mcp.is_empty(),
        }
    }
}

/// The boundary facts a suggestion answer must respect.
#[derive(Clone, Copy, Debug)]
struct ValidationRules<'a> {
    /// The language the answer must be written in.
    locale: Locale,
    /// Whether multi-person collaboration must stay out of every answer.
    solo_local: bool,
    /// The Bot's Home Computer kind, when it resolves.
    computer_kind: Option<&'a str>,
    /// Whether a screen capability is actually available.
    has_screen: bool,
    /// Whether image reading is actually available.
    reads_images: bool,
    /// Whether any Skill is enabled for this Bot.
    has_skills: bool,
    /// Whether any MCP server is connected for this Bot.
    has_mcp: bool,
}

impl ValidationRules<'_> {
    /// Whether installed plugins or Skills exist for the Model to mention.
    fn has_extensions(&self) -> bool {
        self.has_skills || self.has_mcp
    }

    /// Whether the Home Computer is the caller's local machine.
    fn has_local_computer(&self) -> bool {
        self.computer_kind
            .is_some_and(|kind| kind.eq_ignore_ascii_case("local"))
    }
}

/// One cached answer and when it expires.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedSuggestions {
    /// The three suggestions to answer with.
    suggestions: Vec<String>,
    /// When the entry stops answering.
    expires_at: Instant,
}

type CacheKey = (Id, [u8; 32]);

/// The command layer's in-memory cache of validated suggestion answers.
///
/// It is keyed by the acting Account and the redacted context fingerprint. A
/// cache hit answers before any Model resolution or Provider call. Only a
/// Model-generated answer that passed every validation rule is stored:
/// configuring a Model after an empty-Chat fallback takes effect at once, and
/// a transient Provider failure can recover on the next refresh. The cache is
/// bounded and expires entries at [`CACHE_TTL`].
pub(crate) struct SuggestionCache {
    entries: Mutex<HashMap<CacheKey, CachedSuggestions>>,
}

impl SuggestionCache {
    /// Builds an empty cache.
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Returns one fresh Model answer for this Account and context fingerprint.
    fn get(&self, account: Id, fingerprint: [u8; 32]) -> Option<Vec<String>> {
        let mut entries = self.entries.lock().ok()?;
        let now = Instant::now();
        let key = (account, fingerprint);
        let entry = entries.get(&key)?;
        if now < entry.expires_at {
            return Some(entry.suggestions.clone());
        }
        entries.remove(&key);
        None
    }

    /// Stores one validated Model answer at the current time.
    fn insert(&self, account: Id, fingerprint: [u8; 32], suggestions: Vec<String>) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let now = Instant::now();
        entries.retain(|_, entry| entry.expires_at > now);
        let Some(expires_at) = now.checked_add(CACHE_TTL) else {
            return;
        };
        let key = (account, fingerprint);
        if !entries.contains_key(&key) && entries.len() >= CACHE_CAPACITY {
            let oldest = entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                entries.remove(&oldest);
            }
        }
        entries.insert(
            key,
            CachedSuggestions {
                suggestions,
                expires_at,
            },
        );
    }

    /// Returns how many answers the cache holds, for command tests.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries
            .lock()
            .map(|entries| entries.len())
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
    let reply = context.plane.assist_complete(account.id, prompt).await;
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
fn validate_suggestions(output: &str, rules: &ValidationRules<'_>) -> Option<Vec<String>> {
    let parsed: Vec<String> = serde_json::from_str(output.trim()).ok()?;
    if parsed.len() != SUGGESTION_COUNT {
        return None;
    }
    let mut suggestions = Vec::with_capacity(SUGGESTION_COUNT);
    let mut seen = Vec::with_capacity(SUGGESTION_COUNT);
    for suggestion in parsed {
        let trimmed = suggestion.trim();
        if trimmed.is_empty()
            || trimmed.contains(['\n', '\r'])
            || !valid_suggestion(trimmed, rules)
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
fn valid_suggestion(suggestion: &str, rules: &ValidationRules<'_>) -> bool {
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
    if !length_ok || suggestion.contains(['!', '！']) {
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

    fn rules(locale: Locale) -> ValidationRules<'static> {
        ValidationRules {
            locale,
            solo_local: false,
            computer_kind: Some("local"),
            has_screen: true,
            reads_images: true,
            has_skills: true,
            has_mcp: true,
        }
    }

    fn valid_en() -> &'static str {
        r#"["Help me plan the week ahead.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#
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
        assert_eq!(validated[0], "Help me plan the week ahead.");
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
                format!("Use {jargon} to plan the week ahead."),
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
            r#"["Create a research assistant that cites its sources.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
            r#"["Make another helper to answer mail for me.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
        ] {
            assert_eq!(
                validate_suggestions(reply, &rules(Locale::En)),
                None,
                "new Bot inducement is rejected"
            );
        }
        assert_eq!(
            validate_suggestions(
                r#"["帮我创建一个查资料的 Bot","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#,
                &rules(Locale::Zh)
            ),
            None,
            "the retired Chinese new-Bot prompt is rejected"
        );
    }

    #[test]
    fn validation_rejects_collaboration_when_solo_local_and_unavailable_capabilities() {
        let collaboration = r#"["Invite a colleague to plan the week with me.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#;
        assert!(validate_suggestions(collaboration, &rules(Locale::En)).is_some());
        let mut solo = rules(Locale::En);
        solo.solo_local = true;
        assert_eq!(validate_suggestions(collaboration, &solo), None);
        let chinese = r#"["帮我拉同事一起整理本周的安排","告诉我你现在最能帮上忙的事","把本周要做的事排成几步按时跟进"]"#;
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
                r#"["Take a screenshot of my screen for me.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
                &no_screen
            ),
            None
        );

        // No image reading: photo and screenshot suggestions fail.
        let mut no_images = rules(Locale::En);
        no_images.reads_images = false;
        assert_eq!(
            validate_suggestions(
                r#"["Read the images in my folder for me.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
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
                r#"["Use your plugins to plan the week ahead.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
                &no_extensions
            ),
            None
        );

        // No connected MCP: connected-tool suggestions fail.
        let mut no_mcp = rules(Locale::En);
        no_mcp.has_mcp = false;
        assert_eq!(
            validate_suggestions(
                r#"["Use your connected tools to plan the week ahead.","Use my computer to tidy the files.","Set a weekly check-in for this work."]"#,
                &no_mcp
            ),
            None
        );

        // A non-local Computer cannot be called the caller's local machine.
        let mut hosted = rules(Locale::En);
        hosted.computer_kind = Some("hosted");
        assert_eq!(
            validate_suggestions(
                r#"["Use this computer to tidy the files for me.","Plan the week ahead for me.","Set a weekly check-in for this work."]"#,
                &hosted
            ),
            None
        );

        // No Computer at all: computer and file suggestions fail.
        let mut no_computer = rules(Locale::En);
        no_computer.computer_kind = None;
        assert_eq!(
            validate_suggestions(
                r#"["Use my computer to tidy the files.","Plan the week ahead for me.","Set a weekly check-in for this work."]"#,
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
}
