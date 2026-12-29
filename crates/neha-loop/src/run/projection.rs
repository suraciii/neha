//! Projects a run's history into the Messages one Model request sends.

use std::collections::HashMap;

use neha::computer::Picture;
use neha::usage::Usage;

use crate::model::{Message, Role, ToolSpec};

use super::Compaction;

/// The reply tokens a window reserves: a quarter of the window (at least one
/// token), capped by the Model's maximum output, so a window of four tokens or
/// more keeps at least three quarters for input.
///
/// A window of one token or less cannot hold both a token of input and a
/// token of output, so it has no reserve to compute.
fn effective_output_reserve(context_window: u32, max_output: u32) -> Option<u32> {
    if context_window <= 1 {
        return None;
    }

    Some(max_output.min((context_window / 4).max(1)))
}

/// The tokens one request may spend on input before it must be trimmed.
///
/// The budget leaves the Model's output reservation free; a window of one
/// token or less has no input space to trim into.
#[must_use]
pub fn input_budget(context_window: u32, max_output: u32) -> Option<u32> {
    let reserve = effective_output_reserve(context_window, max_output)?;

    Some(context_window - reserve)
}

/// The tokens of recent Chat history a pressure compaction keeps raw.
///
/// Sixteen percent of the input budget, matching the default retention ratio
/// of DSH's compaction policy. `None` means the window has no input budget.
#[must_use]
pub fn retain_tokens(context_window: u32, max_output: u32) -> Option<u32> {
    let budget = input_budget(context_window, max_output)?;
    let retained = u64::from(budget) * 16 / 100;

    Some(u32::try_from(retained).unwrap_or(u32::MAX))
}

/// The largest reply one request asks for on the wire.
///
/// The catalog declares some Models with an output limit as large as their
/// window (`256K/256K`), and a long input leaves less room than the declared
/// limit: a Provider then refuses `prompt + max_tokens > window`. A limit
/// that reaches the window first shrinks to the window's output reserve; the
/// result then stays inside the room the estimated input leaves, less a
/// small safety margin for the estimate. When the estimated input leaves no
/// room, the limit falls to one token rather than keeping a limit the
/// Provider would refuse; the loop's projection and compaction have already
/// run before this point. A short input keeps the declared limit
/// (`1M/384K` still asks for 384K). An unknown window leaves the limit alone.
#[must_use]
pub fn wire_max_output(context_window: u32, max_output: u32, estimated_input: u32) -> u32 {
    if context_window == 0 {
        return max_output;
    }
    let capped = if max_output >= context_window {
        effective_output_reserve(context_window, max_output).unwrap_or(max_output)
    } else {
        max_output
    };
    let margin = (context_window / 64).max(1);
    let remaining = context_window
        .saturating_sub(estimated_input)
        .saturating_sub(margin)
        .max(1);

    capped.min(remaining)
}

/// Returns the tokens a Provider counts as input: everything but the reply.
pub(super) fn prompt_tokens(usage: Usage) -> u32 {
    let tokens = usage
        .uncached_input
        .saturating_add(usage.cache_read)
        .saturating_add(usage.cache_write);

    u32::try_from(tokens).unwrap_or(u32::MAX)
}

/// The characters of one text as the Model reads it.
///
/// A character is a Unicode scalar value, not a UTF-8 byte: a CJK character
/// costs one character like a Latin one.
fn text_chars(text: &str) -> u64 {
    u64::try_from(text.chars().count()).unwrap_or(u64::MAX)
}

/// The characters of one Message as the Model reads it.
pub fn message_chars(message: &Message) -> u64 {
    parts_chars(
        message.content.as_deref(),
        message.tool_call_id.as_deref(),
        &message.tool_calls,
    )
}

/// The characters of some Messages as the Model reads them.
pub fn chars_of(messages: &[Message]) -> u64 {
    messages.iter().map(message_chars).sum()
}

/// Whether a Unicode scalar typically costs ~1 whole token on its own
/// (CJK ideographs, Kana, Hangul, and fullwidth forms) rather than ~1/4 token
/// like Latin text.
fn is_wide_token_char(character: char) -> bool {
    matches!(
        character,
        '\u{3000}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{20000}'..='\u{2FA1F}'
    )
}

/// Token-estimation units for one text: Latin/ASCII scalars count 1 unit
/// (~0.25 token each), while CJK/wide scalars count 4 units (~1 token each).
fn text_token_units(text: &str) -> u64 {
    text.chars().fold(0u64, |acc, character| {
        acc.saturating_add(if is_wide_token_char(character) { 4 } else { 1 })
    })
}

/// Token-estimation units for one Message.
///
/// A picture carries no text, yet a vision Model tiles it into 28-pixel
/// patches and reads roughly one token per patch, so a 1080p screen costs about
/// 2,700 tokens rather than one flat figure for every picture: the old
/// thousand-token figure under-charged a large screenshot by two thirds, so a
/// few rounds of rendered pages could reach the window without the estimate
/// noticing. [`picture_tokens`] bounds each picture at the floor and ceiling a
/// Provider actually bills. A pruned result drops its pictures with its text.
fn message_token_units(message: &Message) -> u64 {
    #[cfg(test)]
    MESSAGE_UNIT_COUNTS.with(|counts| counts.set(counts.get() + 1));

    let mut units = message.content.as_deref().map_or(0, text_token_units);
    units = units.saturating_add(message.tool_call_id.as_deref().map_or(0, text_token_units));
    for call in &message.tool_calls {
        units = units
            .saturating_add(text_token_units(&call.id))
            .saturating_add(text_token_units(&call.name))
            .saturating_add(text_token_units(&call.arguments));
    }
    for picture in &message.pictures {
        units = units.saturating_add(
            u64::from(picture_tokens(picture.width, picture.height)).saturating_mul(4),
        );
    }

    units
}

/// The pixel edge of one vision patch a Model tiles a picture into.
///
/// The vision encoders behind the Providers here cut an image into 28-pixel
/// squares and spend about one token per patch on the patches they read, so the
/// patch grid, not the compressed byte size, sets a picture's cost.
const PICTURE_PATCH_EDGE: u32 = 28;

/// The fewest tokens a Provider bills for one picture.
///
/// A thumbnail covers a single patch, yet every Provider here charges a minimum
/// image budget of about 85 tokens; reporting less would let a chat full of
/// avatars look nearly free.
const PICTURE_TOKEN_FLOOR: u32 = 85;

/// The most tokens a Provider reads from one picture.
///
/// A Provider downsamples a large image into its own tile budget (about 4,096
/// tokens), so charging the raw patch count would estimate a 4K screen at ten
/// times what the Provider bills and compact far too early.
const PICTURE_TOKEN_CEILING: u32 = 4_096;

/// The tokens one picture of unknown size costs.
///
/// A picture whose header reported no dimensions still reaches the Model, and
/// the flat thousand-token figure the estimate used before is the honest answer
/// when the patch grid cannot be computed.
const PICTURE_TOKEN_FALLBACK: u32 = 1_024;

/// The tokens one picture costs a vision Model, estimated from its patch grid.
///
/// The pixels are rounded up per axis to whole [`PICTURE_PATCH_EDGE`] patches,
/// then the product is clamped into the range a Provider bills: at least
/// [`PICTURE_TOKEN_FLOOR`], at most [`PICTURE_TOKEN_CEILING`]. A picture whose
/// header reported no size falls back to [`PICTURE_TOKEN_FALLBACK`]. The
/// intermediate product is a `u64`, so two huge reported dimensions saturate
/// into the ceiling instead of wrapping into a tiny number.
pub(super) fn picture_tokens(width: u32, height: u32) -> u32 {
    if width == 0 || height == 0 {
        return PICTURE_TOKEN_FALLBACK;
    }
    let patches = u64::from(width.div_ceil(PICTURE_PATCH_EDGE))
        .saturating_mul(u64::from(height.div_ceil(PICTURE_PATCH_EDGE)));
    let tokens = u32::try_from(patches).unwrap_or(u32::MAX);

    tokens.clamp(PICTURE_TOKEN_FLOOR, PICTURE_TOKEN_CEILING)
}

/// Token-estimation units for a slice of Messages.
fn token_units_of(messages: &[Message]) -> u64 {
    messages.iter().map(message_token_units).sum()
}

/// Token-estimation units for one JSON value as a tool schema serializes it.
///
/// The shape follows `neha-model-client`'s `json_char_len`: a scalar has a
/// fixed width, a string adds its two quotes, an array adds its two brackets,
/// and an object adds its two braces plus each key and its separator. Scalar
/// text is weighted like [`text_token_units`] rather than measured in bytes,
/// so a CJK schema costs what the Model reads and nothing is serialized to
/// count it.
fn json_token_units(value: &serde_json::Value) -> u64 {
    use serde_json::Value;

    match value {
        Value::Null => 4,
        Value::Bool(_) => 5,
        Value::Number(_) => 8,
        Value::String(text) => text_token_units(text).saturating_add(2),
        Value::Array(items) => items
            .iter()
            .fold(2u64, |acc, item| acc.saturating_add(json_token_units(item))),
        Value::Object(map) => map.iter().fold(2u64, |acc, (key, value)| {
            acc.saturating_add(text_token_units(key))
                .saturating_add(4)
                .saturating_add(json_token_units(value))
        }),
    }
}

// Test-only count of the passes that count the tool schemas a request
// carries, so a test can prove one pass covers a whole projection.
#[cfg(test)]
std::thread_local! {
    static TOOL_SCHEMA_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Test-only count of the Message unit counts, so a test can prove a pruning
// edit counts only the edited Message instead of the whole projection.
#[cfg(test)]
std::thread_local! {
    static MESSAGE_UNIT_COUNTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Token-estimation units for the tool schemas a request carries.
fn tool_token_units(tools: &[ToolSpec]) -> u64 {
    #[cfg(test)]
    TOOL_SCHEMA_PASSES.with(|passes| passes.set(passes.get() + 1));

    tools
        .iter()
        .map(|tool| {
            text_token_units(&tool.name)
                .saturating_add(text_token_units(&tool.description))
                .saturating_add(json_token_units(&tool.parameters))
        })
        .fold(0u64, u64::saturating_add)
}

/// The tokens a count of estimation units costs, at four units per token.
fn tokens_of(units: u64) -> u32 {
    u32::try_from(units / 4).unwrap_or(u32::MAX)
}

/// Estimates the tokens a request costs, weighting wide CJK characters at one
/// token each, other characters at four characters per token, and each
/// picture a Message carries by its 28-pixel patch grid, clamped to the range
/// a Provider bills.
#[must_use]
pub fn estimate_tokens(messages: &[Message], tools: &[ToolSpec]) -> u32 {
    tokens_of(token_units_of(messages).saturating_add(tool_token_units(tools)))
}

/// Estimates the tokens of an optional system message, a history slice, and
/// tool schemas without cloning the history into a combined vector.
#[must_use]
pub fn estimate_tokens_with_system(
    system: Option<&Message>,
    messages: &[Message],
    tools: &[ToolSpec],
) -> u32 {
    let sys = system.map_or(0, message_token_units);
    tokens_of(
        sys.saturating_add(token_units_of(messages))
            .saturating_add(tool_token_units(tools)),
    )
}

/// The token budget above which a conversation prunes and compacts.
///
/// The pressure threshold is the smaller of 80% of the window and the input
/// budget left after a headroom reserve capped at 65536 tokens and scaled to
/// one eighth of the window. The pressure threshold is positive and strictly
/// below the input budget; `None` means the window cannot hold such a threshold
/// (a window of one token or less, or one whose reserve leaves a single token
/// for input), so the request is not compacted.
#[must_use]
pub fn context_threshold(context_window: u32, max_output: u32) -> Option<u32> {
    let reserve = effective_output_reserve(context_window, max_output)?;
    let budget = context_window - reserve;
    let ceiling = budget.checked_sub(1)?;
    if ceiling == 0 {
        // A single input token cannot carry a positive threshold below it.
        return None;
    }
    let headroom = 65_536.min(context_window / 8);
    let eighty_percent = u32::try_from(u64::from(context_window) * 4 / 5).unwrap_or(u32::MAX);
    let threshold = eighty_percent.min(
        context_window
            .saturating_sub(reserve)
            .saturating_sub(headroom),
    );

    Some(threshold.clamp(1, ceiling))
}

/// Proactive background pre-compaction trigger: 78% of `context_threshold`.
///
/// Strictly below `context_threshold` on every valid window (~60%–65% of the
/// input budget on 128k–1M models), leaving ~22% runway for normal follow-up
/// turns while compaction finishes asynchronously in the background.
#[must_use]
pub fn soft_line_threshold(context_window: u32, max_output: u32) -> Option<u32> {
    let threshold = context_threshold(context_window, max_output)?;
    let soft = u32::try_from(u64::from(threshold) * 78 / 100).unwrap_or(threshold);
    (soft > 0 && soft < threshold).then_some(soft)
}

/// Whether a run may compact at all in this window.
///
/// An unknown window may still be too small for the request the Provider
/// refused, so the run makes one cut and compares the result. A known window
/// with no positive threshold below its input budget has no pressure point to
/// compact into: a Provider error then ends the run unchanged.
pub(super) fn may_compact(context_window: u32, max_output: u32) -> bool {
    context_window == 0 || context_threshold(context_window, max_output).is_some()
}

/// The Provider's own count of the last request, and the exact prefix it sent.
///
/// The prefix is fingerprinted, not counted: the loop's raw Messages keep the
/// original tool results while a request replaces the old ones with
/// placeholders, so the same length can cover different text. The pruning
/// state records which old results that request sent pruned, so a later step
/// restores exactly that form without re-deriving it.
#[derive(Clone)]
pub(super) struct Anchor {
    /// The input tokens the Provider reported for that request.
    pub(super) tokens: u32,
    /// One fingerprint per Message that request sent, in order.
    pub(super) prefix: Vec<Fingerprint>,
    /// Which old tool results that request sent pruned, by index.
    pub(super) pruned_state: HashMap<usize, PruneKind>,
}

/// How one old tool result was pruned in the request a Provider counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PruneKind {
    /// The result was replaced by the placeholder naming its call.
    Placeholder,
    /// The result's middle was clipped to a head and a tail.
    Clipped,
}

/// One Message's identity in a request prefix: its role, size, and content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fingerprint {
    role: u8,
    pub(super) chars: u64,
    hash: u64,
}

/// Returns the identity of one Message as a request prefix entry.
///
/// A tool result is identified by its call identifier as well as its text, so
/// an original result and the placeholder that replaces it never look alike.
/// Its pictures are part of that identity too: a request that dropped them
/// sends different bytes to the Model even though its text is unchanged, so it
/// must not reuse a count the Provider reported beside them.
pub(super) fn fingerprinted(message: &Message) -> Fingerprint {
    fingerprint_of(
        message.role,
        message.content.as_deref(),
        message.tool_call_id.as_deref(),
        &message.tool_calls,
        &message.pictures,
    )
}

/// Returns the identity one Message's fields would carry as a prefix entry.
///
/// Each picture mixes in its dimensions and its byte length under the same
/// hash: a screen and a page of the same text differ by what the Model reads,
/// and a picture replaced by one of another size or payload changes the
/// fingerprint. Characters stay the text's own, because a picture is not
/// character input to anything that compares `Fingerprint::chars`.
fn fingerprint_of(
    role: Role,
    content: Option<&str>,
    tool_call_id: Option<&str>,
    tool_calls: &[crate::model::ToolCall],
    pictures: &[Picture],
) -> Fingerprint {
    use std::hash::{Hash as _, Hasher as _};

    let role = match role {
        Role::System => 0,
        Role::User => 1,
        Role::Assistant => 2,
        Role::Tool => 3,
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut hasher);
    tool_call_id.hash(&mut hasher);
    for call in tool_calls {
        call.id.hash(&mut hasher);
        call.name.hash(&mut hasher);
        call.arguments.hash(&mut hasher);
    }
    pictures.len().hash(&mut hasher);
    for picture in pictures {
        picture.width.hash(&mut hasher);
        picture.height.hash(&mut hasher);
        picture.bytes.len().hash(&mut hasher);
    }

    Fingerprint {
        role,
        chars: parts_chars(content, tool_call_id, tool_calls),
        hash: hasher.finish(),
    }
}

/// The characters of one Message's parts as the Model reads them.
fn parts_chars(
    content: Option<&str>,
    tool_call_id: Option<&str>,
    tool_calls: &[crate::model::ToolCall],
) -> u64 {
    let mut chars = content.map_or(0, text_chars);
    chars = chars.saturating_add(tool_call_id.map_or(0, text_chars));
    for call in tool_calls {
        chars = chars
            .saturating_add(text_chars(&call.id))
            .saturating_add(text_chars(&call.name))
            .saturating_add(text_chars(&call.arguments));
    }

    chars
}

/// Whether one request prefix matches the fingerprinted prefix of the last one.
fn prefix_matches(prefix: &[Fingerprint], messages: &[Message]) -> bool {
    prefix.len() <= messages.len()
        && prefix
            .iter()
            .zip(messages)
            .all(|(fingerprint, message)| *fingerprint == fingerprinted(message))
}

/// The Messages one request sends, and the estimate that decided them.
pub(super) struct Projection {
    /// The Messages after the system Message.
    pub(super) messages: Vec<Message>,
    /// The tokens the projection is estimated to cost.
    pub(super) estimate: u32,
    /// Which old tool results this projection pruned, by index.
    pub(super) pruned: HashMap<usize, PruneKind>,
    /// Token units of each Message, in the projection's order, once every
    /// Message has been counted.
    ///
    /// While an anchor still covers its prefix the prefix is not counted, so
    /// this stays `None` and the counted tail lives in `anchored`.
    units: Option<Vec<u64>>,
    /// Token units of the tool schemas, counted at most once per projection.
    ///
    /// An anchored request never counts them: the Provider's count already
    /// covers the schemas it saw.
    tool_units: Option<u64>,
    /// Token units of every Message plus the tool schemas, while no anchor
    /// covers the projection.
    total_units: u64,
    /// The Provider's anchored count while the anchored prefix still matches.
    anchored: Option<AnchoredCount>,
}

/// The Provider's count and the units of the Messages after its prefix.
struct AnchoredCount {
    /// The input tokens the Provider reported for the anchored request.
    tokens: u32,
    /// The first index after the anchored prefix.
    prefix_len: usize,
    /// Token units of the Messages after the prefix.
    rest_units: u64,
    /// Token units of each Message after the prefix, in order.
    tail_units: Vec<u64>,
}

impl Projection {
    /// Builds a projection from its Messages.
    ///
    /// An anchored request counts only the Messages after its prefix and never
    /// counts the tool schemas; any other request counts each Message and the
    /// tool schemas once.
    fn new(
        messages: Vec<Message>,
        tools: &[ToolSpec],
        anchor: Option<&Anchor>,
        pruned: HashMap<usize, PruneKind>,
    ) -> Self {
        let matched = anchor.filter(|anchor| prefix_matches(&anchor.prefix, &messages));
        let (units, tool_units, total_units, anchored) = match matched {
            // Check the anchor before counting anything: a warm prefix reuses
            // the Provider's count and only its new tail needs counting.
            Some(anchor) => {
                let prefix_len = anchor.prefix.len();
                let tail_units: Vec<u64> = messages[prefix_len..]
                    .iter()
                    .map(message_token_units)
                    .collect();
                let rest_units = tail_units.iter().copied().fold(0u64, u64::saturating_add);
                (
                    None,
                    None,
                    0,
                    Some(AnchoredCount {
                        tokens: anchor.tokens,
                        prefix_len,
                        rest_units,
                        tail_units,
                    }),
                )
            }
            None => {
                let units: Vec<u64> = messages.iter().map(message_token_units).collect();
                let tool_units = tool_token_units(tools);
                let total_units = units.iter().copied().fold(tool_units, u64::saturating_add);
                (Some(units), Some(tool_units), total_units, None)
            }
        };
        let mut projection = Self {
            messages,
            estimate: 0,
            pruned,
            units,
            tool_units,
            total_units,
            anchored,
        };
        projection.refresh_estimate();
        projection
    }

    /// Returns the estimate the current units imply.
    fn refresh_estimate(&mut self) {
        self.estimate = match &self.anchored {
            Some(anchored) => anchored
                .tokens
                .saturating_add(tokens_of(anchored.rest_units)),
            None => tokens_of(self.total_units),
        };
    }

    /// Replaces the old tool result at `index` with its placeholder.
    fn replace_tool_result(&mut self, index: usize, tools: &[ToolSpec]) {
        let changed = replace_tool_result(&mut self.messages[index]);
        self.pruned.insert(index, PruneKind::Placeholder);
        if changed {
            self.recount(index, tools);
        }
    }

    /// Clips the old tool result at `index`, returning whether it changed.
    fn clip_tool_result(&mut self, index: usize, tools: &[ToolSpec]) -> bool {
        if !clip_tool_result(&mut self.messages[index]) {
            return false;
        }
        self.pruned.insert(index, PruneKind::Clipped);
        self.recount(index, tools);
        true
    }

    /// Updates the estimate by the unit difference one edited Message made.
    fn recount(&mut self, index: usize, tools: &[ToolSpec]) {
        if self
            .anchored
            .as_ref()
            .is_some_and(|anchored| index < anchored.prefix_len)
        {
            // A replacement inside the anchored prefix makes the Provider's
            // count describe different text: the estimate starts over, and
            // the prefix and tool schemas are counted now, once.
            self.invalidate_anchor(tools);
            return;
        }
        let new_units = message_token_units(&self.messages[index]);
        if let Some(anchored) = self.anchored.as_mut() {
            let tail_index = index - anchored.prefix_len;
            let old_units = std::mem::replace(&mut anchored.tail_units[tail_index], new_units);
            anchored.rest_units = anchored
                .rest_units
                .saturating_sub(old_units)
                .saturating_add(new_units);
        } else {
            let units = self
                .units
                .as_mut()
                .expect("a non-anchored projection counted every Message");
            let old_units = std::mem::replace(&mut units[index], new_units);
            self.total_units = self
                .total_units
                .saturating_sub(old_units)
                .saturating_add(new_units);
        }
        self.refresh_estimate();
    }

    /// Drops the anchor after an edit inside its prefix and counts the prefix
    /// and the tool schemas once, so the estimate starts from zero over the
    /// projection.
    fn invalidate_anchor(&mut self, tools: &[ToolSpec]) {
        let Some(anchored) = self.anchored.take() else {
            return;
        };
        let mut units = Vec::with_capacity(self.messages.len());
        units.extend(
            self.messages[..anchored.prefix_len]
                .iter()
                .map(message_token_units),
        );
        units.extend(anchored.tail_units);
        let tool_units = *self
            .tool_units
            .get_or_insert_with(|| tool_token_units(tools));
        self.total_units = units.iter().copied().fold(tool_units, u64::saturating_add);
        self.units = Some(units);
        self.refresh_estimate();
    }

    /// Appends one Message to the projection and updates its incremental
    /// estimate so subsequent per-index edits stay aligned with `units` and
    /// `tail_units`.
    pub(super) fn push_message(&mut self, message: Message) {
        let added = message_token_units(&message);
        self.messages.push(message);
        if let Some(anchored) = self.anchored.as_mut() {
            anchored.tail_units.push(added);
            anchored.rest_units = anchored.rest_units.saturating_add(added);
        } else if let Some(units) = self.units.as_mut() {
            units.push(added);
            self.total_units = self.total_units.saturating_add(added);
        }
        self.refresh_estimate();
    }

    /// Merges one runtime hint onto a trailing User turn, or appends a fresh
    /// User turn when the projection ends on another role, keeping the
    /// incremental unit tables and estimate in sync.
    pub(super) fn append_user_hint(&mut self, hint: &str, tools: &[ToolSpec]) {
        if let Some(last_index) = self
            .messages
            .len()
            .checked_sub(1)
            .filter(|&index| self.messages[index].role == Role::User)
        {
            let content = self.messages[last_index].content.get_or_insert_default();
            if !content.is_empty() {
                content.push_str("\n\n");
            }
            content.push_str(hint);
            self.recount(last_index, tools);
        } else {
            self.push_message(Message::user(hint));
        }
    }

    /// Returns the unanchored heuristic token estimate of the projection so
    /// overflow comparisons and targets share one unit space with unanchored
    /// retry candidates.
    pub(super) fn unanchored_estimate(&self, tools: &[ToolSpec]) -> u32 {
        if self.anchored.is_none() {
            self.estimate
        } else {
            estimate_tokens(&self.messages, tools)
        }
    }

    /// Replaces the Messages and estimates them from zero, without an anchor.
    pub(super) fn replace_messages(&mut self, messages: Vec<Message>, tools: &[ToolSpec]) {
        self.messages = messages;
        self.recount_messages(tools);
    }

    /// Recounts the projection from zero after its Messages were edited in
    /// place, without an anchor.
    pub(super) fn recount_messages(&mut self, tools: &[ToolSpec]) {
        let tool_units = tool_token_units(tools);
        let units: Vec<u64> = self.messages.iter().map(message_token_units).collect();
        self.total_units = units.iter().copied().fold(tool_units, u64::saturating_add);
        self.units = Some(units);
        self.tool_units = Some(tool_units);
        self.anchored = None;
        self.refresh_estimate();
    }
}

/// The characters and the picture bytes of one candidate projection.
///
/// A recovery from `context_too_large` compares two projections to decide
/// whether a smaller candidate is worth retrying, and neither the character
/// count nor the estimate answers that alone: dropping pictures shortens what
/// the Model reads while the characters of the text stay identical, so an
/// estimate that counts pictures can rise while the request gets cheaper. The
/// pair keeps both figures in one place, measured exactly as the projection
/// itself counts text (see [`chars_of`]) and as the wire spends picture bytes,
/// so the retry rule in `request` never re-derives a second convention.
///
/// The `context_too_large` recovery in `request` is the caller this serves.
pub(super) fn projection_chars_and_picture_bytes(projection: &Projection) -> (u64, u64) {
    let chars = chars_of(&projection.messages);
    let picture_bytes = projection
        .messages
        .iter()
        .flat_map(|message| &message.pictures)
        .fold(0u64, |bytes, picture| {
            bytes.saturating_add(u64::try_from(picture.bytes.len()).unwrap_or(u64::MAX))
        });

    (chars, picture_bytes)
}

/// Reports whether an overflow recovery candidate is strictly smaller than the
/// request the Provider just refused, in any of the three ways a request can
/// shrink - characters, picture bytes, or a dropped Provider-native
/// continuation - without growing along the remaining axes.
///
/// The last-resort slim and `request` share this one authoritative judgement:
/// a retry is accepted only when it is smaller than what was refused, so the
/// same text is never sent again. Dropping a picture may add a short omission
/// marker while it still lowers the estimated cost, so a picture-only drop is
/// accepted when the estimate says the request got cheaper.
pub(super) fn is_smaller_than_sent(
    candidate: &Projection,
    sent_chars: u64,
    sent_pic_bytes: u64,
    sent_estimate: u32,
    sent_has_continuation: bool,
) -> bool {
    let (candidate_chars, candidate_pic_bytes) = projection_chars_and_picture_bytes(candidate);

    shrunk_figures(
        candidate_chars,
        candidate_pic_bytes,
        candidate.estimate,
        sent_chars,
        sent_pic_bytes,
        sent_estimate,
        sent_has_continuation,
    )
}

/// The one shrink rule [`is_smaller_than_sent`] applies, over figures a caller
/// already holds so a staged slim does not recount the whole projection.
#[allow(clippy::too_many_arguments)]
fn shrunk_figures(
    candidate_chars: u64,
    candidate_pic_bytes: u64,
    candidate_estimate: u32,
    sent_chars: u64,
    sent_pic_bytes: u64,
    sent_estimate: u32,
    sent_has_continuation: bool,
) -> bool {
    // The retry never carries a continuation, so dropping one counts as a
    // shrink only when the text and the pictures did not grow.
    let text_shrank = candidate_chars < sent_chars && candidate_pic_bytes <= sent_pic_bytes;
    let pictures_shrank = candidate_pic_bytes < sent_pic_bytes
        && (candidate_chars <= sent_chars || candidate_estimate < sent_estimate);
    let continuation_dropped = sent_has_continuation
        && candidate_chars <= sent_chars
        && candidate_pic_bytes <= sent_pic_bytes;

    text_shrank || pictures_shrank || continuation_dropped
}

/// The largest number of tool results a projection keeps raw.
pub const KEPT_TOOL_RESULTS: usize = 3;

/// The text a pruned tool result carries: it names the call it answered and
/// the tool that reads the original back.
const PRUNED_TOOL_RESULT: &str = "tool result removed from context; call ";

/// The characters above which an old tool result's middle is clipped.
const TOOL_RESULT_CLIP_CHARS: usize = 8_192;

/// The characters an old tool result keeps from its start when clipped.
const TOOL_RESULT_HEAD_CHARS: usize = 4_096;

/// The characters an old tool result keeps from its end when clipped.
const TOOL_RESULT_TAIL_CHARS: usize = 1_024;

/// The marker an old tool result carries where its clipped middle was.
const TOOL_RESULT_MIDDLE_PRUNED: &str = "\n\n[... tool result middle pruned ...]\n\n";

/// The percentage of the pressure threshold that placeholder pruning targets
/// once triggered.
///
/// Pruning slightly past the trigger threshold creates hysteresis so a long Run
/// does not rewrite the anchored prefix on every consecutive step while hovering
/// right at the pressure line.
const PRUNE_HYSTERESIS_PERCENT: u64 = 85;

/// Returns the indices of the tool results older than the newest `kept` ones,
/// always preserving the most recent `plan` tool result so the Model never
/// loses sight of its own active checklist during a long Run.
///
/// `kept` is a parameter rather than [`KEPT_TOOL_RESULTS`] alone because the
/// last-resort overflow slim (see [`slim_for_overflow_for_budget`]) keeps fewer
/// results than a normal pressure prune; both share this one definition of
/// "old".
fn old_tool_result_indices(messages: &[Message], kept: usize) -> Vec<usize> {
    let latest_plan_result = latest_plan_result_index(messages);
    let results: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == Role::Tool)
        .map(|(index, _)| index)
        .collect();
    let removable = results.len().saturating_sub(kept);

    results[..removable]
        .iter()
        .copied()
        .filter(|index| Some(*index) != latest_plan_result)
        .collect()
}

/// Returns the index of the newest `plan` tool result, the one the prune and
/// the last-resort slim both protect so the Model keeps its active checklist.
fn latest_plan_result_index(messages: &[Message]) -> Option<usize> {
    let plan_call_ids: std::collections::HashSet<&str> = messages
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .flat_map(|message| message.tool_calls.iter())
        .filter(|call| call.name == neha::tool::PLAN)
        .map(|call| call.id.as_str())
        .collect();
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| {
            (message.role == Role::Tool
                && message
                    .tool_call_id
                    .as_deref()
                    .is_some_and(|id| plan_call_ids.contains(id)))
            .then_some(index)
        })
}

/// The content a placeholder carries for one tool call identifier.
fn placeholder_content(call: &str) -> String {
    format!(
        "[{PRUNED_TOOL_RESULT}{call} — use read_history(call_id=\"{call}\") if you need it again]"
    )
}

/// The content a clipped tool result carries, or `None` when it is short
/// enough to stay whole.
fn clipped_content(content: &str) -> Option<String> {
    let chars = content.chars().count();
    if chars <= TOOL_RESULT_CLIP_CHARS {
        return None;
    }
    let head: String = content.chars().take(TOOL_RESULT_HEAD_CHARS).collect();
    let tail: String = content
        .chars()
        .skip(chars - TOOL_RESULT_TAIL_CHARS)
        .collect();

    Some(format!("{head}{TOOL_RESULT_MIDDLE_PRUNED}{tail}"))
}

/// Replaces one old tool result with the placeholder naming its call and the
/// tool that reads the original back.
///
/// A picture is part of the result's body: it drops with the text, so an old
/// screenshot costs nothing in the request.
fn replace_tool_result(message: &mut Message) -> bool {
    let call = message.tool_call_id.as_deref().unwrap_or_default();
    let content = placeholder_content(call);
    let changed = message.content.as_deref() != Some(content.as_str());
    message.content = Some(content);
    message.pictures.clear();
    changed
}

/// Clips one old tool result longer than the clip threshold to its head and
/// tail, keeping whole Unicode characters. Returns whether it changed.
fn clip_tool_result(message: &mut Message) -> bool {
    let Some(content) = message.content.as_deref() else {
        return false;
    };
    let Some(clipped) = clipped_content(content) else {
        return false;
    };
    message.content = Some(clipped);
    message.pictures.clear();

    true
}

/// Restores the pruning state the anchored request sent, by index.
///
/// A recorded placeholder or clipped body is rebuilt from the raw Message and
/// accepted only when it is the exact form the Provider counted; a raw Message
/// whose text changed since then stays whole, and the anchor's own prefix
/// check then counts the candidate from zero.
fn restore_anchored_pruning(
    messages: &mut [Message],
    anchor: &Anchor,
    pruned: &mut HashMap<usize, PruneKind>,
) {
    for index in old_tool_result_indices(messages, KEPT_TOOL_RESULTS) {
        let Some(kind) = anchor.pruned_state.get(&index).copied() else {
            continue;
        };
        let Some(sent) = anchor.prefix.get(index) else {
            continue;
        };
        let message = &mut messages[index];
        match kind {
            PruneKind::Placeholder => {
                let placeholder =
                    placeholder_content(message.tool_call_id.as_deref().unwrap_or_default());
                if fingerprint_of(
                    message.role,
                    Some(&placeholder),
                    message.tool_call_id.as_deref(),
                    &message.tool_calls,
                    &[],
                ) == *sent
                {
                    message.content = Some(placeholder);
                    message.pictures.clear();
                    pruned.insert(index, PruneKind::Placeholder);
                }
            }
            PruneKind::Clipped => {
                let Some(clipped) = message.content.as_deref().and_then(clipped_content) else {
                    continue;
                };
                if fingerprint_of(
                    message.role,
                    Some(&clipped),
                    message.tool_call_id.as_deref(),
                    &message.tool_calls,
                    &[],
                ) == *sent
                {
                    message.content = Some(clipped);
                    message.pictures.clear();
                    pruned.insert(index, PruneKind::Clipped);
                }
            }
        }
    }
}

/// Returns the candidate projection with its estimate under `anchor`.
///
/// Any old tool result the anchored request already sent as a placeholder or a
/// clipped body returns to that exact form before estimating, so a later step
/// keeps the warm KV-cache prefix and reuses the Provider's anchored count
/// even when the unanchored heuristic falls below the pruning threshold.
fn projection_of(messages: &[Message], tools: &[ToolSpec], anchor: Option<&Anchor>) -> Projection {
    let mut projection = messages.to_vec();
    let mut pruned = HashMap::new();
    if let Some(anchor) = anchor {
        restore_anchored_pruning(&mut projection, anchor, &mut pruned);
    }

    Projection::new(projection, tools, anchor, pruned)
}

/// Replaces old tool results with placeholders, oldest first, until the
/// projection fits `budget` or no old result remains.
///
/// Each replacement costs only that Message's unit difference: one after the
/// anchored prefix keeps the Provider's count, and one inside it invalidates
/// the anchor so the estimate starts over the whole candidate.
fn trim_for_budget(mut projection: Projection, budget: u32, tools: &[ToolSpec]) -> Projection {
    if projection.estimate < budget {
        return projection;
    }
    for index in old_tool_result_indices(&projection.messages, KEPT_TOOL_RESULTS) {
        projection.replace_tool_result(index, tools);
        if projection.estimate < budget {
            break;
        }
    }

    projection
}

/// Prunes old tool results without a Model call until the projection fits
/// `threshold`, drops below the hysteresis target once triggered, or no old
/// result remains.
///
/// The newest [`KEPT_TOOL_RESULTS`] results stay raw. Any result the anchored
/// request already sent as a placeholder or clipped body was already restored
/// by [`projection_of`]. Remaining old results longer than the clip threshold
/// lose their middle, keeping a head and a tail; when the projection still
/// reaches `threshold`, old results become placeholders, oldest first, until
/// the estimate drops below the hysteresis target or none remain. The
/// incremental estimate keeps each edit at that Message's difference from the
/// previous count.
fn prune_tool_results_until(
    mut projection: Projection,
    threshold: u32,
    tools: &[ToolSpec],
) -> Projection {
    if projection.estimate < threshold {
        return projection;
    }
    let old = old_tool_result_indices(&projection.messages, KEPT_TOOL_RESULTS);
    if old.is_empty() {
        return projection;
    }
    let mut clipped = false;
    for &index in &old {
        clipped |= projection.clip_tool_result(index, tools);
    }
    if clipped && projection.estimate < threshold {
        return projection;
    }
    let target = u32::try_from(u64::from(threshold) * PRUNE_HYSTERESIS_PERCENT / 100)
        .unwrap_or(threshold)
        .max(1)
        .min(threshold);
    for &index in &old {
        projection.replace_tool_result(index, tools);
        if projection.estimate < target {
            break;
        }
    }

    projection
}

/// The tool results a last-resort overflow slim keeps raw.
///
/// One, not [`KEPT_TOOL_RESULTS`]: this runs only after a Provider refused the
/// request as too large and a Model-driven compaction produced nothing, so the
/// choice is a much smaller retry or no retry at all. The newest result stays
/// because it is the answer the Model is reasoning about; the `plan` result is
/// protected separately, so the active checklist survives either way.
pub(super) const OVERFLOW_KEPT_TOOL_RESULTS: usize = 1;

/// The note a Message carries when the last-resort slim dropped its pictures.
const OVERFLOW_IMAGE_OMITTED: &str = "[image omitted due to context limit]";

/// The marker a clipped tool result carries where its middle was.
///
/// It names the Record cursor that still holds the full output, so the Model
/// can read back the ranges it needs instead of losing the result.
fn overflow_tool_truncated_marker(call: &str) -> String {
    format!(
        "\n\n[... tool result truncated due to context limit; full output stays in the record — \
         use read_history(call_id=\"{call}\") to inspect specific ranges ...]\n\n"
    )
}

/// The marker a clipped User or Assistant text carries where its middle was.
const OVERFLOW_TEXT_TRUNCATED: &str = "\n\n[... text truncated due to context limit; full message \
     stays in the record — use read_history or search_history if needed ...]\n\n";

/// The characters above which the last-resort slim clips the newest tool result
/// and the newest `plan` result.
const EMERGENCY_TOOL_CLIP_CHARS: usize = 4_608;
/// The characters the clipped newest tool result keeps from its start.
const EMERGENCY_TOOL_HEAD_CHARS: usize = 3_072;
/// The characters the clipped newest tool result keeps from its end.
const EMERGENCY_TOOL_TAIL_CHARS: usize = 1_024;
/// The characters above which the last-resort slim clips a User text body.
const EMERGENCY_USER_CLIP_CHARS: usize = 8_192;
/// The characters a clipped User text body keeps from its start.
const EMERGENCY_USER_HEAD_CHARS: usize = 4_096;
/// The characters a clipped User text body keeps from its end.
const EMERGENCY_USER_TAIL_CHARS: usize = 2_048;
/// The characters a clipped Assistant text body keeps from its end.
const EMERGENCY_ASSISTANT_TAIL_CHARS: usize = 1_024;
/// The smallest text body the progressive halving stage leaves on one Message.
const EMERGENCY_MIN_FLOOR_CHARS: usize = 1_024;

/// Replaces the middle of `content` with `marker`, keeping whole Unicode
/// characters at both ends.
fn clip_middle(content: &str, head_chars: usize, tail_chars: usize, marker: &str) -> String {
    let chars = content.chars().count();
    let head: String = content.chars().take(head_chars).collect();
    let tail: String = content
        .chars()
        .skip(chars.saturating_sub(tail_chars))
        .collect();

    format!("{head}{marker}{tail}")
}

/// Drops one Message's pictures and states the omission once, so the Model
/// learns a picture existed rather than never seeing one.
fn omit_pictures(message: &mut Message) -> bool {
    if message.pictures.is_empty() {
        return false;
    }
    message.pictures.clear();
    let content = message.content.get_or_insert_default();
    if !content.contains(OVERFLOW_IMAGE_OMITTED)
        && !content.contains(neha::model::NON_VISION_PICTURE_NOTE)
    {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(OVERFLOW_IMAGE_OMITTED);
    }

    true
}

/// The figures one candidate Message contributes to a shrink comparison.
fn message_figures(message: &Message) -> (u64, u64) {
    let chars = message_chars(message);
    let picture_bytes = message.pictures.iter().fold(0u64, |bytes, picture| {
        bytes.saturating_add(u64::try_from(picture.bytes.len()).unwrap_or(u64::MAX))
    });

    (chars, picture_bytes)
}

/// Applies one edit to a Message, keeps the candidate's figures and estimate up
/// to date, and returns whether the Message changed.
fn edit_message(
    projection: &mut Projection,
    index: usize,
    tools: &[ToolSpec],
    figures: &mut (u64, u64),
    edit: impl FnOnce(&mut Message) -> bool,
) -> bool {
    let before = message_figures(&projection.messages[index]);
    if !edit(&mut projection.messages[index]) {
        return false;
    }
    let after = message_figures(&projection.messages[index]);
    figures.0 = figures.0.saturating_sub(before.0).saturating_add(after.0);
    figures.1 = figures.1.saturating_sub(before.1).saturating_add(after.1);
    projection.recount(index, tools);

    true
}

/// Clips an oversized newest tool result, naming the Record cursor that still
/// holds the full output. Returns whether it changed.
fn clip_overflow_tool_result(message: &mut Message) -> bool {
    let Some(content) = message.content.as_deref() else {
        return false;
    };
    let chars = content.chars().count();
    if chars <= EMERGENCY_TOOL_CLIP_CHARS {
        return false;
    }
    let marker =
        overflow_tool_truncated_marker(message.tool_call_id.as_deref().unwrap_or_default());
    let clipped = clip_middle(
        content,
        EMERGENCY_TOOL_HEAD_CHARS,
        EMERGENCY_TOOL_TAIL_CHARS,
        &marker,
    );
    if clipped.chars().count() >= chars {
        return false;
    }
    message.content = Some(clipped);

    true
}

/// Replaces the newest tool result with its placeholder when that is strictly
/// shorter in characters. Returns whether it changed.
fn replace_overflow_tool_result(message: &mut Message) -> bool {
    let placeholder = placeholder_content(message.tool_call_id.as_deref().unwrap_or_default());
    let current_chars = message
        .content
        .as_deref()
        .map_or(0, |content| content.chars().count());
    if placeholder.chars().count() >= current_chars {
        return false;
    }
    message.content = Some(placeholder);
    message.pictures.clear();

    true
}

/// Clips an oversized User or Assistant text body. Returns whether it changed.
fn clip_overflow_text(message: &mut Message, head_chars: usize, tail_chars: usize) -> bool {
    let Some(content) = message.content.as_deref() else {
        return false;
    };
    if content.chars().count() <= EMERGENCY_USER_CLIP_CHARS {
        return false;
    }
    let clipped = clip_middle(content, head_chars, tail_chars, OVERFLOW_TEXT_TRUNCATED);
    message.content = Some(clipped);

    true
}

/// Halves an oversized plain-text body down to the floor, keeping 60% of the
/// target as its head and 40% as its tail. Returns whether it changed.
///
/// Near the floor the truncation marker can make the "halved" form as long as
/// the body it replaces, so an edit that does not shorten the Message is
/// refused: without that check a target the fixed prompt overhead makes
/// unreachable would loop forever.
fn halve_overflow_text(message: &mut Message) -> bool {
    let Some(content) = message.content.as_deref() else {
        return false;
    };
    let chars = content.chars().count();
    if chars <= EMERGENCY_MIN_FLOOR_CHARS {
        return false;
    }
    let target = (chars / 2).max(EMERGENCY_MIN_FLOOR_CHARS);
    let head = target * 60 / 100;
    let clipped = clip_middle(content, head, target - head, OVERFLOW_TEXT_TRUNCATED);
    if clipped.chars().count() >= chars {
        return false;
    }
    message.content = Some(clipped);

    true
}

/// Shrinks a request whose Provider refused it as too large, without a Model
/// call, in five progressively deeper stages that stop as soon as the candidate
/// is smaller than the refused request and under `target_budget` when one is
/// given.
///
/// This is the last resort behind [`CompactionMode::Overflow`]. One oversized
/// result, `plan`, User body, a long Assistant body, or many medium Messages
/// can each keep the request over the window after a Model-driven compaction
/// has nothing left to cut, so the stages widen what may shrink without ever
/// touching tool-call pairing:
///
/// 1. Drop every picture (stating the omission) and replace old tool results
///    with their placeholders when that is strictly shorter.
/// 2. Clip the newest tool result and the newest `plan` result to a head and a
///    tail that name the Record cursor, then fall back to replacing the newest
///    result with its placeholder (never the `plan` result, which already keeps
///    its head and tail).
/// 3. Clip oversized User texts from oldest to newest.
/// 4. Clip oversized Assistant texts, never touching `tool_calls` or any tool
///    Message.
/// 5. Halve every remaining non-System User/Assistant text body, oldest first,
///    down to a floor, until the target is met or every body reached it.
///
/// Returns whether anything changed. The candidate's figures and estimate are
/// kept up to date with each edit, so a pass over a large history never
/// recounts the whole projection.
#[allow(clippy::too_many_arguments)]
pub(super) fn slim_for_overflow_for_budget(
    projection: &mut Projection,
    tools: &[ToolSpec],
    target_budget: Option<u32>,
    sent_chars: u64,
    sent_pic_bytes: u64,
    sent_estimate: u32,
    sent_has_continuation: bool,
) -> bool {
    let satisfied = |projection: &Projection, figures: (u64, u64)| {
        shrunk_figures(
            figures.0,
            figures.1,
            projection.estimate,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            sent_has_continuation,
        ) && target_budget.is_none_or(|budget| projection.estimate < budget)
    };
    let mut figures = projection_chars_and_picture_bytes(projection);
    if satisfied(projection, figures) {
        return false;
    }
    let mut changed = false;

    // Stage 1: pictures and old tool results.
    for index in 0..projection.messages.len() {
        changed |= edit_message(projection, index, tools, &mut figures, omit_pictures);
    }
    for index in old_tool_result_indices(&projection.messages, OVERFLOW_KEPT_TOOL_RESULTS) {
        changed |= edit_message(
            projection,
            index,
            tools,
            &mut figures,
            replace_overflow_tool_result,
        );
    }
    if satisfied(projection, figures) {
        return changed;
    }

    // Stage 2: the newest tool result, the newest `plan` result, then the
    // newest tool result's placeholder.
    let newest_tool = projection
        .messages
        .iter()
        .rposition(|message| message.role == Role::Tool);
    let latest_plan = latest_plan_result_index(&projection.messages);
    if let Some(index) = newest_tool
        && edit_message(
            projection,
            index,
            tools,
            &mut figures,
            clip_overflow_tool_result,
        )
    {
        changed = true;
        if satisfied(projection, figures) {
            return changed;
        }
    }
    if let Some(index) = latest_plan
        && edit_message(
            projection,
            index,
            tools,
            &mut figures,
            clip_overflow_tool_result,
        )
    {
        changed = true;
        if satisfied(projection, figures) {
            return changed;
        }
    }
    if let Some(index) = newest_tool
        && Some(index) != latest_plan
        && edit_message(
            projection,
            index,
            tools,
            &mut figures,
            replace_overflow_tool_result,
        )
    {
        changed = true;
        if satisfied(projection, figures) {
            return changed;
        }
    }

    // Stage 3: oversized User texts, oldest first.
    for index in 0..projection.messages.len() {
        if projection.messages[index].role != Role::User {
            continue;
        }
        if edit_message(projection, index, tools, &mut figures, |message| {
            clip_overflow_text(
                message,
                EMERGENCY_USER_HEAD_CHARS,
                EMERGENCY_USER_TAIL_CHARS,
            )
        }) {
            changed = true;
            if satisfied(projection, figures) {
                return changed;
            }
        }
    }

    // Stage 4: oversized Assistant texts, oldest first, leaving every
    // `tool_calls` list and tool Message exactly as it was.
    for index in 0..projection.messages.len() {
        if projection.messages[index].role != Role::Assistant {
            continue;
        }
        if edit_message(projection, index, tools, &mut figures, |message| {
            clip_overflow_text(
                message,
                EMERGENCY_USER_HEAD_CHARS,
                EMERGENCY_ASSISTANT_TAIL_CHARS,
            )
        }) {
            changed = true;
            if satisfied(projection, figures) {
                return changed;
            }
        }
    }

    // Stage 5: progressive halving of every remaining User/Assistant text body,
    // down to a floor, across passes until the target is met or nothing can
    // shrink further. `halve_overflow_text` edits only `content` and leaves
    // `tool_calls` untouched, so Assistant turns carrying tool calls can still
    // shed long narration safely.
    loop {
        let mut halved = false;
        for index in 0..projection.messages.len() {
            if !matches!(
                projection.messages[index].role,
                Role::User | Role::Assistant
            ) {
                continue;
            }
            if edit_message(projection, index, tools, &mut figures, halve_overflow_text) {
                halved = true;
                changed = true;
                if satisfied(projection, figures) {
                    return changed;
                }
            }
        }
        if !halved {
            break;
        }
    }

    changed
}

/// Projects one request: old tool results become placeholders until the input
/// fits, and the estimate says what the projection costs.
///
/// The anchor covers the prefix of the previous request. While the candidate
/// projection still starts with that exact prefix the Provider's count is
/// reused; once a replacement lands inside it, the estimate starts from zero
/// over the projection instead.
pub(super) fn project(
    messages: &[Message],
    tools: &[ToolSpec],
    anchor: Option<&Anchor>,
    context_window: u32,
    max_output: u32,
) -> Projection {
    let projection = projection_of(messages, tools, anchor);
    let Some(budget) = input_budget(context_window, max_output) else {
        return projection;
    };

    trim_for_budget(projection, budget, tools)
}

/// Projects one request for a Model whose image support `reads_images` states.
///
/// The single entry a request uses, so every path that rebuilds a projection -
/// the first request, a compaction, an overflow candidate, a truncation retry -
/// applies the same rule. A Run whose Model reads no images still renders
/// screenshots: the record keeps them beside the action's result and the handoff
/// observation still counts them, but the pixels are not sent, so the User is
/// not billed image tokens for bytes this Model cannot read.
///
/// Dropping a picture also states that it was dropped: the Model is told, once
/// per Message, that it does not read images, using the one sentence the model
/// adapters and the Bot's User-turn attachment already use. Without it a
/// text-only Model reads a tool result that says "screenshot 2x2" and has no way
/// to know an image was omitted rather than never made, so it would guess.
///
/// The pictures are dropped from a copy of the history *before* projecting, not
/// from the finished projection: the anchor holds the fingerprints of the
/// Messages a previous request sent, and a fingerprint includes a Message's
/// pictures. Stripping afterwards would leave every later request's prefix
/// looking changed, losing the warm count on every step of a picture-heavy Run.
/// The loop's own history keeps its pictures either way.
pub(super) fn project_for_model(
    messages: &[Message],
    tools: &[ToolSpec],
    anchor: Option<&Anchor>,
    context_window: u32,
    max_output: u32,
    reads_images: bool,
) -> Projection {
    if reads_images || messages.iter().all(|message| message.pictures.is_empty()) {
        return project_for_request(messages, tools, anchor, context_window, max_output);
    }
    let mut text_only = messages.to_vec();
    for message in &mut text_only {
        if message.pictures.is_empty() {
            continue;
        }
        message.pictures.clear();
        message.content = Some(neha::model::non_vision_content(message.content.as_deref()));
    }

    project_for_request(&text_only, tools, anchor, context_window, max_output)
}

/// Projects one request at its pressure point and its hard input budget.
///
/// Any old tool result the anchored request already sent as a placeholder or
/// clipped body is restored up front by [`projection_of`] so the warm KV-cache
/// prefix and anchored token count stay intact even below the threshold. When
/// the estimate reaches the window's pressure threshold, remaining old tool
/// results are pruned without a Model call first: the newest
/// [`KEPT_TOOL_RESULTS`] stay raw, longer old results lose their middle, and
/// when the projection still reaches the threshold the old results become
/// placeholders. A projection that still reaches the threshold is left for the
/// loop to summarize; one that does not is sent without a summary. The hard
/// input budget still trims old results to placeholders when the pressure pass
/// did not run or was not enough for the window.
pub(super) fn project_for_request(
    messages: &[Message],
    tools: &[ToolSpec],
    anchor: Option<&Anchor>,
    context_window: u32,
    max_output: u32,
) -> Projection {
    let mut projection = projection_of(messages, tools, anchor);
    if let Some(threshold) = context_threshold(context_window, max_output)
        && projection.estimate >= threshold
    {
        projection = prune_tool_results_until(projection, threshold, tools);
    }
    let Some(budget) = input_budget(context_window, max_output) else {
        return projection;
    };

    trim_for_budget(projection, budget, tools)
}

/// Returns a copy of `messages` with old tool results pruned to placeholders
/// when the unanchored estimate reaches the Model's input budget.
///
/// Leaves `messages` untouched when the input already fits (preserving a warm
/// prefix for private calls like compaction flush), and keeps the newest
/// tool results raw when pruning runs.
#[must_use]
pub fn prune_for_budget(
    messages: &[Message],
    tools: &[ToolSpec],
    context_window: u32,
    max_output: u32,
) -> Vec<Message> {
    project(messages, tools, None, context_window, max_output).messages
}

/// Puts a compaction projection after the loop's system Message.
pub(super) fn with_system(messages: &[Message], compaction: Compaction) -> Vec<Message> {
    let system = compaction.system.or_else(|| {
        messages
            .first()
            .filter(|message| message.role == Role::System)
            .and_then(|message| message.content.clone())
    });
    let mut kept = Vec::with_capacity(compaction.messages.len() + 1);
    if let Some(system) = system {
        kept.push(Message::system(system));
    }
    kept.extend(compaction.messages);

    kept
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::{
        Anchor, PruneKind, chars_of, context_threshold, estimate_tokens, fingerprinted,
        message_chars, project, project_for_request,
    };
    use crate::model::{Message, ToolCall, ToolSpec};

    fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.to_string(),
        }
    }

    /// Builds an anchor over the Messages a request sent, with the pruning
    /// state it sent at the listed indices.
    fn anchor_with(tokens: u32, messages: &[Message], pruned: &[(usize, PruneKind)]) -> Anchor {
        Anchor {
            tokens,
            prefix: messages.iter().map(fingerprinted).collect(),
            pruned_state: pruned.iter().copied().collect(),
        }
    }

    /// Builds an anchor over Messages a request sent unpruned.
    fn anchor_of(tokens: u32, messages: &[Message]) -> Anchor {
        anchor_with(tokens, messages, &[])
    }

    #[test]
    fn the_context_threshold_scales_with_the_window_and_its_output_reserve() {
        // The output reserve is capped at a quarter of the window and the
        // headroom at 65536 tokens (one eighth of the window once it is small).
        // 1M window with a 384K output: 1M - 250K - 65536.
        assert_eq!(context_threshold(1_000_000, 384_000), Some(684_464));
        // 256K output on a 256K window still leaves three quarters for input.
        assert_eq!(context_threshold(256_000, 256_000), Some(160_000));
        // 200K window and 131K output (GLM-5.1): 80% is larger than the
        // remaining budget after the reserve and headroom.
        assert_eq!(context_threshold(200_000, 131_000), Some(125_000));
        // 128K window and 8K output: 80% of the window is the smaller bound.
        assert_eq!(context_threshold(128_000, 8_000), Some(102_400));
        // A window with no input room has no threshold.
        assert_eq!(context_threshold(0, 0), None);
        assert_eq!(context_threshold(1, 0), None);
        assert_eq!(context_threshold(1, 1), None);
        assert_eq!(super::effective_output_reserve(0, 9), None);
        assert_eq!(super::effective_output_reserve(1, 9), None);
        assert_eq!(
            super::effective_output_reserve(256_000, 256_000),
            Some(64_000)
        );
        // A tiny window keeps a positive threshold strictly below its input
        // budget.
        assert_eq!(super::input_budget(100, 200), Some(75));
        assert_eq!(context_threshold(100, 200), Some(63));
        assert_eq!(context_threshold(1_000, 100), Some(775));
        assert_eq!(context_threshold(5, 100), Some(3));
        assert_eq!(context_threshold(2, 1), None);
        // The reserve, input budget, and retained tail share one formula.
        assert_eq!(super::input_budget(1_000_000, 384_000), Some(750_000));
        assert_eq!(super::input_budget(256_000, 256_000), Some(192_000));
        assert_eq!(super::retain_tokens(128_000, 8_000), Some(19_200));
        assert_eq!(super::retain_tokens(1_000_000, 384_000), Some(120_000));
        assert_eq!(super::retain_tokens(1, 1), None);
    }

    #[test]
    fn the_soft_line_is_always_below_the_pressure_threshold() {
        for (window, output) in [
            (1u32, 0u32),
            (2, 0),
            (100, 200),
            (4_000, 1_000),
            (128_000, 8_000),
            (200_000, 131_000),
            (256_000, 256_000),
            (1_000_000, 384_000),
        ] {
            match (
                super::context_threshold(window, output),
                super::soft_line_threshold(window, output),
            ) {
                (Some(threshold), Some(soft)) => {
                    assert!(soft > 0, "{window}/{output}: {soft}");
                    assert!(
                        soft < threshold,
                        "{window}/{output}: soft {soft} must stay below {threshold}"
                    );
                    assert_eq!(soft, threshold * 78 / 100);
                }
                (None, soft) => assert_eq!(
                    soft, None,
                    "{window}/{output}: a window with no pressure point has no soft line"
                ),
                (Some(threshold), None) => {
                    assert!(
                        threshold == 1,
                        "{window}/{output}: threshold {threshold} has no 78% line"
                    )
                }
            }
        }
    }

    #[test]
    fn the_wire_output_limit_stays_inside_the_room_the_input_leaves() {
        use super::wire_max_output;

        // 256K/256K: the declared limit reaches the window, so it first
        // shrinks to the output reserve; a long input then caps it further.
        assert_eq!(wire_max_output(256_000, 256_000, 1_000), 64_000);
        assert_eq!(wire_max_output(256_000, 256_000, 200_000), 52_000);
        // 200K/131K (GLM-5.1): a short input keeps the declared limit; an
        // input at the pressure threshold leaves less room than that.
        assert_eq!(wire_max_output(200_000, 131_000, 1_000), 131_000);
        assert_eq!(wire_max_output(200_000, 131_000, 150_000), 46_875);
        // 1M/384K: a short input still asks for the full declared limit.
        assert_eq!(wire_max_output(1_000_000, 384_000, 100_000), 384_000);
        // 4096/3072: the limit stays under a short input and follows a long
        // one; a limit as large as the window shrinks to the reserve first.
        assert_eq!(wire_max_output(4_096, 3_072, 500), 3_072);
        assert_eq!(wire_max_output(4_096, 3_072, 2_000), 2_032);
        assert_eq!(wire_max_output(4_096, 4_096, 500), 1_024);
        // Every capped limit plus its input stays inside the window.
        for (window, limit, input) in [
            (256_000u32, 256_000u32, 200_000u32),
            (200_000, 131_000, 150_000),
            (4_096, 3_072, 2_000),
        ] {
            let wire = wire_max_output(window, limit, input);
            assert!(wire < limit, "{wire} is capped below {limit}");
            assert!(
                input.saturating_add(wire) < window,
                "{input} + {wire} must stay below {window}"
            );
        }
    }

    #[test]
    fn a_room_too_small_for_a_reply_still_caps_below_the_window() {
        use super::wire_max_output;

        // A heavy input leaves less room than the declared limit; the wire
        // limit follows the room that remains, never keeping a limit the
        // Provider would refuse for `prompt + max_tokens > window`.
        assert_eq!(wire_max_output(256_000, 256_000, 254_000), 1);
        assert_eq!(wire_max_output(200_000, 131_000, 197_000), 1);
        assert_eq!(wire_max_output(4_096, 3_072, 3_900), 132);
        assert_eq!(wire_max_output(4_096, 3_072, 4_096), 1);
        // Every high-input limit stays inside the window beside its input.
        for (window, limit, input) in [
            (256_000u32, 256_000u32, 254_000u32),
            (256_000, 256_000, 255_999),
            (200_000, 131_000, 197_000),
            (200_000, 131_000, 199_999),
            (4_096, 3_072, 3_900),
            (4_096, 3_072, 4_095),
        ] {
            let wire = wire_max_output(window, limit, input);
            assert!(
                input + wire <= window,
                "{input} + {wire} must stay inside {window}"
            );
        }
        // A tiny window still caps into its reserve and remaining room.
        assert_eq!(wire_max_output(100, 200, 90), 9);
        assert_eq!(wire_max_output(100, 200, 50), 25);
        assert_eq!(wire_max_output(100, 200, 99), 1);
        // An unknown window leaves the declared limit alone.
        assert_eq!(wire_max_output(0, 384_000, 999_999), 384_000);
    }

    #[test]
    fn an_estimate_counts_unicode_characters_and_tool_schemas() {
        // A CJK character is one character, not its three UTF-8 bytes.
        assert_eq!(message_chars(&Message::user("你好")), 2);
        assert_eq!(chars_of(&[Message::user("hello")]), 5);
        let messages = vec![Message::system("ab"), Message::user("cdef")];
        let tools = vec![ToolSpec {
            name: "shell".to_owned(),
            description: "run".to_owned(),
            parameters: json!({}),
        }];

        assert_eq!(estimate_tokens(&messages, &tools), 4);
        assert_eq!(estimate_tokens(&messages, &[]), 1);
        let system = Message::system("12345678".to_owned());
        let mut combined = vec![system.clone()];
        combined.extend(messages.iter().cloned());
        assert_eq!(
            super::estimate_tokens_with_system(Some(&system), &messages, &tools),
            estimate_tokens(&combined, &tools)
        );
        assert_eq!(
            super::estimate_tokens_with_system(None, &messages, &tools),
            estimate_tokens(&messages, &tools)
        );
        // Wide CJK characters still count as one scalar in `message_chars`,
        // while `estimate_tokens` weights them at ~1 token each rather than
        // 0.25 tokens so Chinese/Japanese chats do not hit context_too_large.
        assert_eq!(estimate_tokens(&[Message::user("你好世界")], &[]), 4);
        assert_eq!(estimate_tokens(&[Message::user("hello世界")], &[]), 3);
    }

    #[test]
    fn a_picture_costs_by_its_patch_grid_and_drops_with_its_pruned_result() {
        use neha::computer::Picture;

        fn picture(width: u32, height: u32) -> Picture {
            Picture {
                media_type: "image/jpeg",
                bytes: Vec::new().into(),
                width,
                height,
                display_width: width,
                display_height: height,
            }
        }

        // A 1080p screen tiles into 69 by 39 patches: 2,691 tokens, nearly
        // three times the flat figure the estimate used before, so a few
        // rounds of screens reach the window while a text-only count said
        // they would fit.
        assert_eq!(super::picture_tokens(1_920, 1_080), 2_691);
        let one = Message::tool_result_with_pictures("call-a", "", vec![picture(1_920, 1_080)]);
        // The call id's six units ride beside the picture's quarter-token
        // units, and the estimate divides the sum once.
        assert_eq!(estimate_tokens(&[one], &[]), 2_692);
        let eight =
            Message::tool_result_with_pictures("call-a", "", vec![picture(1_920, 1_080); 8]);
        assert_eq!(estimate_tokens(&[eight], &[]), 21_529);
        // A 4x4 thumbnail is one patch and clamps to the 85-token floor the
        // Provider bills for every image.
        assert_eq!(super::picture_tokens(4, 4), 85);
        let thumb = Message::tool_result_with_pictures("call-a", "", vec![picture(4, 4); 3]);
        assert_eq!(
            estimate_tokens(&[thumb], &[]),
            256,
            "three thumbnails cost three floors, not one apiece in a flat count"
        );
        // Text and pictures add: "hello" and the call id are 11 units.
        let both =
            Message::tool_result_with_pictures("call-a", "hello", vec![picture(1_920, 1_080)]);
        assert_eq!(estimate_tokens(&[both], &[]), 2_693);
        // A picture on a User turn counts the same way.
        let user = Message::user("look").with_pictures(vec![picture(1_920, 1_080); 2]);
        assert_eq!(estimate_tokens(&[user], &[]), 5_383);

        // Rendered pages outrun a small window, and pruning the oldest result
        // drops its pictures with its text: the projection's estimate is a
        // full recount of what it will send.
        let tools = probe_tools();
        let messages = vec![
            Message::system("system"),
            Message::user("go"),
            Message::tool_result_with_pictures(
                "call-a",
                "rendered 8 pages",
                vec![picture(1_920, 1_080); 8],
            ),
            Message::tool_result("call-b", "B".repeat(10)),
            Message::tool_result("call-c", "C".repeat(10)),
            Message::tool_result("call-d", "D".repeat(10)),
        ];
        let (window, max_output) = (5_000, 5_000);
        let projection = project(&messages, &tools, None, window, max_output);
        assert!(
            projection.messages[2]
                .content
                .as_deref()
                .is_some_and(|text| text.starts_with("[tool result removed from context")),
            "eight rendered pages alone outrun the input budget: {:?}",
            projection.messages[2].content
        );
        assert!(
            projection.messages[2].pictures.is_empty(),
            "a pruned result drops its pictures with its text"
        );
        assert!(projection.estimate < super::input_budget(window, max_output).unwrap());
        assert_eq!(
            projection.estimate,
            estimate_tokens(&projection.messages, &tools)
        );

        // With the pictures gone from the raw history the same result fits
        // untouched, so the figure comes from the pictures alone.
        let mut bare = messages.clone();
        bare[2].pictures.clear();
        assert_eq!(
            super::prune_for_budget(&bare, &tools, window, max_output),
            bare,
            "the same text without pictures stays byte-identical"
        );
    }

    #[test]
    fn picture_tokens_bounds_the_patch_grid_at_both_ends() {
        // A header that reported no dimensions still bills the flat figure
        // the estimate used before: the patch grid cannot be computed.
        assert_eq!(super::picture_tokens(0, 0), 1_024);
        assert_eq!(super::picture_tokens(0, 1_080), 1_024);
        assert_eq!(super::picture_tokens(1_920, 0), 1_024);
        // A thumbnail is a single patch and bills the 85-token floor.
        assert_eq!(super::picture_tokens(1, 1), 85);
        assert_eq!(super::picture_tokens(28, 28), 85);
        // A patch grid at the floor still clamps: 29 px rounds up to two
        // patches on that axis, and one patch on the other, for two patches.
        assert_eq!(super::picture_tokens(29, 28), 85);
        // Just past the floor the patch count is billed: 2 by 72 patches.
        assert_eq!(super::picture_tokens(29, 2_000), 144);
        // A 1080p screen reads 69 by 39 patches.
        assert_eq!(super::picture_tokens(1_920, 1_080), 2_691);
        // 4K and beyond clamp to the Server's tile budget instead of charging
        // the raw patch count.
        assert_eq!(super::picture_tokens(3_840, 2_160), 4_096);
        assert_eq!(super::picture_tokens(8_192, 8_192), 4_096);
        // Two absurd reported dimensions saturate into the ceiling rather than
        // wrapping into a few tokens.
        assert_eq!(super::picture_tokens(u32::MAX, u32::MAX), 4_096);
    }

    #[test]
    fn a_picture_sets_a_message_fingerprint_without_changing_its_characters() {
        use neha::computer::Picture;

        fn picture(width: u32, height: u32, bytes: &[u8]) -> Picture {
            Picture {
                media_type: "image/jpeg",
                bytes: bytes.to_vec().into(),
                width,
                height,
                display_width: width,
                display_height: height,
            }
        }

        let text = "the same result text";
        let bare = Message::tool_result("call-a", text);
        let screen =
            Message::tool_result_with_pictures("call-a", text, vec![picture(1_920, 1_080, b"a")]);
        let smaller =
            Message::tool_result_with_pictures("call-a", text, vec![picture(1_024, 768, b"a")]);
        let larger_bytes =
            Message::tool_result_with_pictures("call-a", text, vec![picture(1_920, 1_080, b"ab")]);

        // Characters stay the text's own: pictures are not character input.
        let chars = fingerprinted(&bare).chars;
        for pictured in [&screen, &smaller, &larger_bytes] {
            assert_eq!(fingerprinted(pictured).chars, chars);
        }
        // But the identity a request prefix records does include them, so a
        // request that dropped or swapped a picture is not mistaken for the
        // one the Provider counted.
        assert_ne!(fingerprinted(&bare), fingerprinted(&screen));
        assert_ne!(fingerprinted(&screen), fingerprinted(&smaller));
        assert_ne!(fingerprinted(&screen), fingerprinted(&larger_bytes));
        // The same fields always fingerprint the same way, so a retry of one
        // request still matches its anchor.
        assert_eq!(
            fingerprinted(&bare),
            fingerprinted(&Message::tool_result("call-a", text))
        );
        // The same pictures at the same size are the same identity, so an
        // unchanged step keeps its anchor.
        assert_eq!(
            fingerprinted(&screen),
            fingerprinted(&Message::tool_result_with_pictures(
                "call-a",
                text,
                vec![picture(1_920, 1_080, b"a")],
            ))
        );
        // The prefix check is the caller that matters: an anchor over the
        // pictured result does not match once the pictures are stripped.
        assert!(!super::prefix_matches(
            &[fingerprinted(&screen)],
            std::slice::from_ref(&bare)
        ));
        assert!(super::prefix_matches(
            &[fingerprinted(&screen)],
            std::slice::from_ref(&screen)
        ));
    }

    #[test]
    fn projection_figures_count_text_characters_and_picture_bytes_apart() {
        use neha::computer::Picture;

        fn picture(bytes: &[u8]) -> Picture {
            Picture {
                media_type: "image/jpeg",
                bytes: bytes.to_vec().into(),
                width: 1_920,
                height: 1_080,
                display_width: 1_920,
                display_height: 1_080,
            }
        }

        let messages = vec![
            Message::user("look").with_pictures(vec![picture(&[1; 12]), picture(&[2; 30])]),
            Message::tool_result("call-a", "ok"),
        ];
        let projection = super::Projection::new(messages, &[], None, HashMap::new());
        assert_eq!(
            super::projection_chars_and_picture_bytes(&projection),
            (12, 42),
            "four characters of User text, six of call id and two of result, beside 42 picture bytes"
        );

        // A text-only projection reports no picture bytes, so a recovery can
        // tell "shorter because the text shrank" from "shorter because the
        // pictures left".
        let text_only = super::Projection::new(
            vec![Message::user("look"), Message::tool_result("call-a", "ok")],
            &[],
            None,
            HashMap::new(),
        );
        assert_eq!(
            super::projection_chars_and_picture_bytes(&text_only),
            (12, 0)
        );

        // Dropping the pictures leaves the character count untouched and the
        // picture bytes empty: the pair, not either figure alone, describes the
        // smaller request.
        let mut stripped = projection;
        for message in &mut stripped.messages {
            message.pictures.clear();
        }
        assert_eq!(
            super::projection_chars_and_picture_bytes(&stripped),
            (12, 0)
        );
    }

    /// The figures a slim compares against: characters, picture bytes, and the
    /// estimate of the refused request.
    fn slim_figures(projection: &super::Projection) -> (u64, u64, u32) {
        let (chars, picture_bytes) = super::projection_chars_and_picture_bytes(projection);
        (chars, picture_bytes, projection.estimate)
    }

    #[test]
    fn the_overflow_slim_drops_pictures_and_short_results_keep_their_text() {
        use neha::computer::Picture;

        fn picture(bytes: usize) -> Picture {
            Picture {
                media_type: "image/jpeg",
                bytes: vec![7; bytes].into(),
                width: 1_920,
                height: 1_080,
                display_width: 1_920,
                display_height: 1_080,
            }
        }

        let messages = vec![
            Message::system("system"),
            Message::user("render the page").with_pictures(vec![picture(64)]),
            Message::tool_result_with_pictures("call-a", "A".repeat(12_000), vec![picture(32)]),
            Message::tool_result("call-b", "B".repeat(40)),
            Message::tool_result_with_pictures("call-c", "C".repeat(9_000), vec![picture(16)]),
        ];
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            None,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));

        assert!(
            projection
                .messages
                .iter()
                .all(|message| message.pictures.is_empty()),
            "every picture leaves the candidate: {:?}",
            projection.messages
        );
        assert_eq!(
            projection.messages[1].content.as_deref(),
            Some("render the page\n[image omitted due to context limit]"),
            "a stripped picture states its omission once"
        );
        assert_eq!(
            projection.messages[2].content.as_deref(),
            Some(
                "[tool result removed from context; call call-a — use read_history(call_id=\"call-a\") if you need it again]"
            ),
            "an old long result becomes the placeholder naming it"
        );
        assert_eq!(
            projection.messages[3].content.as_deref(),
            Some("B".repeat(40).as_str()),
            "a result shorter than its placeholder keeps its text: the placeholder would grow it"
        );
        assert_eq!(
            projection.messages[4].content.as_deref(),
            Some(
                format!(
                    "{}\n[image omitted due to context limit]",
                    "C".repeat(9_000)
                )
                .as_str()
            ),
            "the newest result keeps its text and states the omitted picture"
        );

        // The candidate already satisfies the refused request's bounds: a
        // second pass changes nothing and says so, so the caller does not
        // retry a request that will be refused again.
        assert!(
            !super::slim_for_overflow_for_budget(
                &mut projection,
                &[],
                None,
                sent_chars,
                sent_pic_bytes,
                sent_estimate,
                false,
            ),
            "a slim projection stays as it is"
        );
    }

    #[test]
    fn the_overflow_slim_protects_the_newest_plan_result() {
        // Strictly longer than the ~111-character placeholder so removing
        // `latest_plan_result` protection genuinely replaces this result.
        let plan_text = format!(
            "plan recorded: 1/3 done — {}",
            "verify every requirement before moving on; ".repeat(6)
        );
        assert!(
            plan_text.chars().count() > super::placeholder_content("call-plan").chars().count(),
            "the fixture must be longer than its placeholder to prove protection"
        );
        let messages = vec![
            Message::system("system"),
            Message::user("finish three items"),
            Message::assistant_with_calls(
                None,
                vec![call(
                    "call-plan",
                    neha::tool::PLAN,
                    json!({"entries": [{"title": "step 1", "state": "done"}]}),
                )],
            ),
            Message::tool_result("call-plan", plan_text.clone()),
            Message::tool_result("call-1", "A".repeat(12_000)),
            Message::tool_result("call-2", "B".repeat(40)),
        ];
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            None,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        );

        assert_eq!(
            projection.messages[3].content.as_deref(),
            Some(plan_text.as_str()),
            "the active checklist survives the last-resort slim even though it \
             is older than the newest result"
        );
        assert!(
            projection.messages[4]
                .content
                .as_deref()
                .is_some_and(|text| text.starts_with("[tool result removed")),
            "the ordinary old result beside it is still slimmed: {:?}",
            projection.messages[4].content
        );
        assert_eq!(
            projection.messages[5].content.as_deref(),
            Some("B".repeat(40).as_str()),
            "the newest result stays raw"
        );
    }

    #[test]
    fn the_overflow_slim_clips_the_newest_result_and_the_plan_with_record_pointers() {
        use neha::computer::Picture;

        fn picture(bytes: usize) -> Picture {
            Picture {
                media_type: "image/jpeg",
                bytes: vec![7; bytes].into(),
                width: 1_920,
                height: 1_080,
                display_width: 1_920,
                display_height: 1_080,
            }
        }

        // A single oversized newest result: Stage 1 has nothing to shed, so
        // Stage 2 clips its middle and keeps a Record pointer.
        let head = "H".repeat(3_072);
        let tail = "T".repeat(1_024);
        let content = format!("{head}{}{tail}", "M".repeat(20_000));
        let messages = vec![
            Message::system("system"),
            Message::user("read it"),
            Message::assistant_with_calls(
                None,
                vec![call("call-new", "read_file", json!({"path": "big.log"}))],
            ),
            Message::tool_result("call-new", content.clone()),
        ];
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            None,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));

        let clipped = projection.messages[3]
            .content
            .as_deref()
            .expect("the newest result keeps a body");
        assert!(clipped.starts_with(&head));
        assert!(clipped.ends_with(&tail));
        assert!(
            clipped.contains("use read_history(call_id=\"call-new\")"),
            "the clip names the Record cursor: {clipped}"
        );
        assert!(
            projection.messages[2].tool_calls.len() == 1,
            "the tool call stays paired with its result"
        );

        // An oversized `plan` result is older than the newest result and
        // protected from the placeholder, so Stage 2 clips it instead.
        let plan_text = format!(
            "plan recorded: 1/3 done — {}",
            "verify every requirement before moving on; ".repeat(250)
        );
        assert!(plan_text.chars().count() > super::EMERGENCY_TOOL_CLIP_CHARS);
        let messages = vec![
            Message::system("system"),
            Message::user("finish three items"),
            Message::assistant_with_calls(
                None,
                vec![call("call-plan", neha::tool::PLAN, json!({}))],
            ),
            Message::tool_result("call-plan", plan_text.clone()),
            Message::tool_result("call-new", "done"),
        ];
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            None,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));

        let clipped = projection.messages[3]
            .content
            .as_deref()
            .expect("the plan keeps a body");
        assert!(clipped.contains("use read_history(call_id=\"call-plan\")"));
        assert!(clipped.chars().count() < plan_text.chars().count());

        // Stage 1 pictures: a picture-only drop is accepted because the
        // estimate fell even though the omission note added characters.
        let messages = vec![
            Message::system("system"),
            Message::user("look").with_pictures(vec![picture(64)]),
        ];
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            None,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));
        assert!(super::is_smaller_than_sent(
            &projection,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));
        assert!(
            projection.messages[1]
                .content
                .as_deref()
                .is_some_and(|text| text.ends_with("[image omitted due to context limit]"))
        );
    }

    #[test]
    fn the_overflow_slim_clips_a_long_user_text_oldest_first() {
        let long_user = format!("U{}", "u".repeat(20_000));
        let messages = vec![
            Message::system("system"),
            Message::user(long_user),
            Message::assistant_with_calls(
                None,
                vec![call("call-1", "read_file", json!({"path": "a.txt"}))],
            ),
            Message::tool_result("call-1", "ok"),
        ];
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            None,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));

        let user = projection.messages[1]
            .content
            .as_deref()
            .expect("the user text keeps a body");
        assert!(user.starts_with(&format!("U{}", "u".repeat(4_095))));
        assert!(user.contains("use read_history or search_history if needed"));
        assert!(
            user.ends_with(&"u".repeat(2_048)),
            "the long User text keeps its head and tail"
        );
        assert_eq!(
            projection.messages[2].tool_calls.len(),
            1,
            "tool pairing is never touched"
        );
        assert_eq!(
            projection.messages[3].content.as_deref(),
            Some("ok"),
            "tool results are never edited by the text stages"
        );
    }

    #[test]
    fn the_overflow_slim_clips_a_long_assistant_text_without_touching_tool_calls() {
        let long_assistant = format!("A{}", "a".repeat(20_000));
        let messages = vec![
            Message::system("system"),
            Message::user("go"),
            Message::assistant_with_calls(
                Some(long_assistant),
                vec![call("call-1", "read_file", json!({"path": "a.txt"}))],
            ),
            Message::tool_result("call-1", "ok"),
        ];
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            None,
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));

        let assistant = projection.messages[2]
            .content
            .as_deref()
            .expect("the assistant text keeps a body");
        assert!(assistant.starts_with(&format!("A{}", "a".repeat(4_095))));
        assert!(assistant.ends_with(&"a".repeat(1_024)));
        assert!(assistant.contains("use read_history or search_history if needed"));
        assert_eq!(
            projection.messages[2].tool_calls.len(),
            1,
            "tool pairing is never touched"
        );
        assert_eq!(
            projection.messages[2].tool_calls[0].id, "call-1",
            "the call keeps its identifier"
        );
        assert_eq!(
            projection.messages[3].content.as_deref(),
            Some("ok"),
            "tool results are never edited by the text stages"
        );
    }

    #[test]
    fn the_overflow_slim_halves_many_medium_messages_until_the_budget_is_met() {
        let mut messages = vec![Message::system("system")];
        for index in 0..30 {
            messages.push(Message::user(format!("m{index}-{}", "x".repeat(5_990))));
        }
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);
        let target = sent_estimate * 60 / 100;

        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            Some(target),
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));

        assert!(
            projection.estimate < target,
            "many medium messages converge under the tightened target: {} < {target}",
            projection.estimate
        );
        assert!(
            projection.messages.iter().skip(1).all(|message| message
                .content
                .as_deref()
                .is_some_and(|text| !text.is_empty())),
            "every message keeps a body"
        );
    }

    #[test]
    fn the_overflow_slim_terminates_when_the_target_is_unreachable() {
        // The marker makes a body stop shrinking near the floor, so a target
        // the fixed prompt overhead makes unreachable must still end the
        // halving stage instead of looping on an unchanged body.
        let mut messages = vec![Message::system("system")];
        for index in 0..3 {
            messages.push(Message::user(format!("m{index}-{}", "x".repeat(2_000))));
        }
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            Some(1),
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));

        for message in projection.messages.iter().skip(1) {
            let chars = message
                .content
                .as_deref()
                .expect("the User body keeps text")
                .chars()
                .count();
            assert!(
                (1_024..1_200).contains(&chars),
                "the body stops at its marker floor: {chars}"
            );
        }

        // A second pass with nothing left to shed returns without looping.
        assert!(!super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            Some(1),
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));
    }

    #[test]
    fn the_overflow_slim_never_degrades_the_newest_plan_to_a_placeholder() {
        let plan_text = format!("plan recorded — {}", "p".repeat(20_000));
        let messages = vec![
            Message::system("system"),
            Message::user("go"),
            Message::assistant_with_calls(
                None,
                vec![call("call-plan", neha::tool::PLAN, json!({}))],
            ),
            Message::tool_result("call-plan", plan_text),
        ];
        let mut projection = super::Projection::new(messages, &[], None, HashMap::new());
        let (sent_chars, sent_pic_bytes, sent_estimate) = slim_figures(&projection);

        // An unreachable target drives the slim through every stage.
        assert!(super::slim_for_overflow_for_budget(
            &mut projection,
            &[],
            Some(1),
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        ));

        let content = projection.messages[3]
            .content
            .as_deref()
            .expect("the plan keeps a body");
        assert!(content.starts_with("plan recorded"));
        assert!(
            content.contains("use read_history(call_id=\"call-plan\")"),
            "the clipped plan names its Record cursor: {content}"
        );
        assert!(
            !content.starts_with("[tool result removed"),
            "the active checklist is never replaced by a placeholder"
        );
    }

    #[test]
    fn a_model_that_reads_no_images_receives_no_pictures_from_the_projection() {
        use neha::computer::Picture;

        fn picture() -> Picture {
            Picture {
                media_type: "image/jpeg",
                bytes: vec![1, 2, 3].into(),
                width: 1_280,
                height: 800,
                display_width: 1_280,
                display_height: 800,
            }
        }

        let messages = vec![
            Message::system("system"),
            Message::user("look").with_pictures(vec![picture()]),
            Message::tool_result_with_pictures("call-a", "42", vec![picture()]),
        ];
        let reading = super::project_for_model(&messages, &[], None, 0, 0, true);
        assert_eq!(
            reading.messages[1].pictures.len(),
            1,
            "a vision Model still reads the User's picture"
        );
        assert_eq!(
            reading.messages[2].pictures.len(),
            1,
            "and the picture beside the tool result"
        );

        let blind = super::project_for_model(&messages, &[], None, 0, 0, false);
        assert!(
            blind
                .messages
                .iter()
                .all(|message| message.pictures.is_empty()),
            "a Model that reads no images receives no pixels: {:?}",
            blind.messages
        );
        let note = neha::model::NON_VISION_PICTURE_NOTE;
        assert_eq!(
            blind.messages[1].content.as_deref(),
            Some(format!("look\n{note}").as_str()),
            "the User turn states that its picture was omitted"
        );
        assert_eq!(
            blind.messages[2].content.as_deref(),
            Some(format!("42\n{note}").as_str()),
            "the text beside the dropped picture still reaches it, with the note"
        );
        assert_eq!(
            messages[2].pictures.len(),
            1,
            "the raw Messages keep their pictures for the record"
        );
    }

    #[test]
    fn prune_for_budget_keeps_fitting_inputs_and_prunes_oversized_tool_results() {
        let tools = probe_tools();
        let small = vec![
            Message::system("system"),
            Message::user("go"),
            Message::tool_result("call-a", "ok"),
        ];
        assert_eq!(
            super::prune_for_budget(&small, &tools, 10_000, 100),
            small,
            "inputs under budget stay byte-identical for cache reuse"
        );

        let oversized = vec![
            Message::system("system"),
            Message::user("go"),
            Message::tool_result("call-a", "A".repeat(40_000)),
            Message::tool_result("call-b", "B".repeat(10)),
            Message::tool_result("call-c", "C".repeat(10)),
            Message::tool_result("call-d", "D".repeat(10)),
        ];
        let pruned = super::prune_for_budget(&oversized, &tools, 2_000, 100);
        assert!(
            pruned[2]
                .content
                .as_deref()
                .is_some_and(|text| text.contains("call call-a")),
            "oversized older tool result is pruned before flush: {:?}",
            pruned[2].content
        );
        assert_eq!(pruned[5].content.as_deref(), Some("DDDDDDDDDD"));
    }

    /// A tool schema small enough that the counts in the anchor probe stay
    /// readable.
    fn probe_tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "shell".to_owned(),
            description: "run".to_owned(),
            parameters: json!({}),
        }]
    }

    #[test]
    fn an_anchor_covers_only_the_prefix_a_request_actually_sent() {
        // The first request trims a 12,000-character tool result to a
        // placeholder. The next request holds the same raw result again, but
        // trimming it restores the exact placeholder prefix the Provider
        // counted: the anchored count stays valid, and the result is trimmed
        // again so the request really is that prefix.
        let tools = probe_tools();
        let mut messages = vec![
            Message::system("system"),
            Message::user("u".repeat(3_000)),
            Message::tool_result("call-a", "A".repeat(12_000)),
            Message::tool_result("call-b", "B".repeat(10)),
            Message::tool_result("call-c", "C".repeat(10)),
            Message::tool_result("call-d", "D".repeat(10)),
        ];
        // A window of 5,000 tokens with a 5,000-token output leaves 3,750 for
        // input.
        let (window, max_output) = (5_000, 5_000);
        let first = project(&messages, &tools, None, window, max_output);
        let placeholder = first.messages[2].content.as_deref().unwrap();
        assert!(
            placeholder.starts_with("[tool result removed from context; call call-a"),
            "the first request trims the old result: {:?}",
            first.messages[2].content
        );
        assert!(
            placeholder.contains(r#"read_history(call_id="call-a")"#),
            "the placeholder names the tool that reads the result back: {placeholder:?}"
        );
        assert!(
            first.messages[3..].iter().all(|message| {
                message.content.as_deref().is_some_and(|content| {
                    !content.starts_with("[tool result removed from context")
                })
            }),
            "the three newest results stay raw"
        );
        assert_eq!(first.estimate, estimate_tokens(&first.messages, &tools));
        let anchor = anchor_with(36, &first.messages, &[(2, PruneKind::Placeholder)]);

        // Four characters are appended; the raw prefix keeps the original
        // result, which is not the placeholder the anchored request sent.
        messages.push(Message::assistant("done"));
        let second = project(&messages, &tools, Some(&anchor), window, max_output);
        assert!(
            second.messages[2]
                .content
                .as_deref()
                .unwrap()
                .contains("call call-a"),
            "the second request trims the same result again: {:?}",
            second.messages[2].content
        );
        // Trimming restores exactly the placeholder prefix the Provider
        // counted, so its 36 tokens still cover the request: the appended
        // "done" adds one token.
        assert_eq!(
            second.estimate, 37,
            "the anchor covers the restored placeholder prefix"
        );
        assert_ne!(
            second.estimate,
            estimate_tokens(&second.messages, &tools),
            "counting the whole text from zero would report the raw result"
        );
    }

    #[test]
    fn an_anchor_counts_only_what_a_matching_prefix_added() {
        let tools = probe_tools();
        let messages = vec![Message::system("sys"), Message::user("hi")];
        let first = project(&messages, &tools, None, 0, 100);
        let anchor = anchor_of(100, &messages);
        let mut next = messages;
        next.push(Message::user("more"));

        let second = project(&next, &tools, Some(&anchor), 0, 100);

        assert_eq!(second.estimate, 101, "the anchor covers the prefix");
        assert_ne!(second.estimate, estimate_tokens(&second.messages, &tools));
        assert!(first.estimate < second.estimate - 1);
    }

    #[test]
    fn the_estimate_keeps_the_anchor_when_a_new_result_is_pruned() {
        // The previous request cost the Provider 1,800 input tokens. This step
        // appends four tool results; trimming the oldest leaves 730 characters
        // after the anchored prefix, so the estimate is 1,800 + 182 = 1,982 and
        // the step is over its 1,680-token compaction threshold. Counting the
        // whole text from zero again would hide the overage.
        let tools = probe_tools();
        let mut messages = vec![Message::system("system"), Message::user("go")];
        let anchor = anchor_of(1_800, &messages);
        messages.push(Message::tool_result("call-a", "a".repeat(200)));
        messages.push(Message::tool_result("call-b", "b".repeat(200)));
        messages.push(Message::tool_result("call-c", "c".repeat(205)));
        messages.push(Message::tool_result("call-d", "d".repeat(196)));
        // A window of 2,100 tokens with a 100-token output leaves 2,000 for
        // input: the 2,006-token projection trims once and then fits.
        let projection = project(&messages, &tools, Some(&anchor), 2_100, 100);

        assert!(
            projection.messages[2]
                .content
                .as_deref()
                .unwrap()
                .starts_with("[tool result removed from context"),
            "the oldest new result is trimmed: {:?}",
            projection.messages[2].content
        );
        assert_eq!(
            projection.estimate, 1_982,
            "the anchor still covers the prefix before the trimmed result"
        );
        assert!(
            projection.estimate > 1_680,
            "the compaction threshold sees the step as over"
        );
        assert_eq!(context_threshold(2_100, 100), Some(1_680));
        assert_ne!(
            projection.estimate,
            estimate_tokens(&projection.messages, &tools),
            "counting the whole text again would hide the overage"
        );
    }

    #[test]
    fn a_pruned_message_inside_the_anchor_prefix_counts_from_zero() {
        // The Provider counted 5,000 tokens for exactly these Messages. A trim
        // that replaces the result inside that prefix invalidates the count:
        // the estimate starts over the candidate projection instead.
        let tools = probe_tools();
        let messages = vec![
            Message::system("system"),
            Message::user("u".repeat(3_000)),
            Message::tool_result("call-a", "A".repeat(12_000)),
            Message::tool_result("call-b", "B".repeat(10)),
            Message::tool_result("call-c", "C".repeat(10)),
            Message::tool_result("call-d", "D".repeat(10)),
        ];
        let anchor = anchor_of(5_000, &messages);
        let projection = project(&messages, &tools, Some(&anchor), 6_000, 6_000);

        assert!(
            projection.messages[2]
                .content
                .as_deref()
                .unwrap()
                .contains("call call-a"),
            "the old result inside the anchored prefix is trimmed: {:?}",
            projection.messages[2].content
        );
        assert_eq!(
            projection.estimate,
            estimate_tokens(&projection.messages, &tools),
            "a replacement inside the prefix invalidates the anchored count"
        );
        assert!(projection.estimate < 5_000);
    }

    #[test]
    fn a_second_step_can_reuse_the_anchor_after_trimming_the_same_result() {
        // The previous step was sent with its oldest result trimmed to the
        // placeholder this step restores at the same position. The Provider
        // counted 4,350 input tokens for that request; the step appends one
        // call and result (108 characters, 27 tokens), so the candidate is
        // 4,377 tokens: over the 4,320-token threshold. Counting the whole
        // text from zero would report 1,083 and skip the compaction.
        let tools = vec![ToolSpec {
            name: "shell".to_owned(),
            description: "d".repeat(4_000),
            parameters: json!({}),
        }];
        let mut raw = vec![Message::system("system"), Message::user("go")];
        for (id, content) in [
            ("call-a", "A".repeat(300_000)),
            ("call-b", "B".repeat(10)),
            ("call-c", "C".repeat(10)),
            ("call-d", "D".repeat(10)),
        ] {
            raw.push(Message::assistant_with_calls(
                None,
                vec![call(id, "shell", json!({}))],
            ));
            raw.push(Message::tool_result(id, content));
        }
        // The first step's raw text is over the 5,300-token input budget, so
        // its oldest result becomes a placeholder.
        let first = project(&raw, &tools, None, 5_400, 100);
        assert!(
            first.messages[3]
                .content
                .as_deref()
                .unwrap()
                .contains("call call-a"),
            "{:?}",
            first.messages[3].content
        );
        let anchor = anchor_with(4_350, &first.messages, &[(3, PruneKind::Placeholder)]);

        // The step appends one more call and result after the sent prefix.
        let mut next = raw;
        next.push(Message::assistant_with_calls(
            None,
            vec![call("call-e", "shell", json!({}))],
        ));
        next.push(Message::tool_result("call-e", "e".repeat(89)));
        let second = project(&next, &tools, Some(&anchor), 5_400, 100);

        assert!(
            second.messages[3]
                .content
                .as_deref()
                .unwrap()
                .contains("call call-a"),
            "the same result is trimmed to the same placeholder: {:?}",
            second.messages[3].content
        );
        assert_eq!(
            fingerprinted(&second.messages[3]),
            anchor.prefix[3],
            "the restored placeholder is the prefix the Provider counted"
        );
        assert_eq!(context_threshold(5_400, 100), Some(4_320));
        assert_eq!(
            second.estimate, 4_377,
            "the Provider's count plus the 27 appended tokens"
        );
        assert!(
            second.estimate > 4_320,
            "the step is over the compaction threshold"
        );
        assert_eq!(
            estimate_tokens(&second.messages, &tools),
            1_083,
            "counting the whole text from zero would hide the overage"
        );
    }

    /// The prompt of [`a_second_step_can_reuse_the_anchor_after_trimming_the_same_result`]:
    /// one 300,000-character result the first request sent as a placeholder,
    /// then one more call and result in a 5,400-token window.
    fn anchored_placeholder_prompt() -> (Vec<Message>, Vec<ToolSpec>, Anchor, Vec<Message>) {
        let tools = vec![ToolSpec {
            name: "shell".to_owned(),
            description: "d".repeat(4_000),
            parameters: json!({}),
        }];
        let mut raw = vec![Message::system("system"), Message::user("go")];
        for (id, content) in [
            ("call-a", "A".repeat(300_000)),
            ("call-b", "B".repeat(10)),
            ("call-c", "C".repeat(10)),
            ("call-d", "D".repeat(10)),
        ] {
            raw.push(Message::assistant_with_calls(
                None,
                vec![call(id, "shell", json!({}))],
            ));
            raw.push(Message::tool_result(id, content));
        }
        let first = project(&raw, &tools, None, 5_400, 100);
        let anchor = anchor_with(4_350, &first.messages, &[(3, PruneKind::Placeholder)]);
        let mut next = raw.clone();
        next.push(Message::assistant_with_calls(
            None,
            vec![call("call-e", "shell", json!({}))],
        ));
        next.push(Message::tool_result("call-e", "e".repeat(89)));
        (raw, tools, anchor, next)
    }

    #[test]
    fn a_second_step_keeps_the_placeholder_the_anchor_counted_instead_of_reinflating_it() {
        let (_raw, tools, mut anchor, next) = anchored_placeholder_prompt();
        assert_eq!(context_threshold(5_400, 100), Some(4_320));
        // The Provider counted 4,290 tokens for the placeholder prefix; the
        // 27 appended tokens stay under the 4,320-token pressure threshold,
        // so the restored placeholder alone fits and nothing else is pruned.
        anchor.tokens = 4_290;
        let projection = project_for_request(&next, &tools, Some(&anchor), 5_400, 100);

        assert_eq!(
            fingerprinted(&projection.messages[3]),
            anchor.prefix[3],
            "the placeholder the Provider counted is restored, not a clipped body: {:?}",
            projection.messages[3].content
        );
        assert!(
            !projection.messages[3]
                .content
                .as_deref()
                .is_some_and(|text| text.contains("tool result middle pruned"))
        );
        assert_eq!(
            projection.estimate, 4_317,
            "the Provider's count plus the 27 appended tokens covers the step"
        );
        for index in [5, 7, 9, 11] {
            assert!(
                projection.messages[index]
                    .content
                    .as_deref()
                    .is_none_or(|text| !text.starts_with("[tool result removed")),
                "a step under the threshold prunes nothing else: {index}"
            );
        }
        assert_ne!(
            projection.estimate,
            estimate_tokens(&projection.messages, &tools),
            "counting the restored placeholder from zero would hide the step"
        );
    }

    #[test]
    fn a_second_step_under_the_heuristic_threshold_still_keeps_anchored_pruned_results() {
        // Step 1 sent a small-text result (for example, a screenshot whose
        // image tokens are invisible to the text heuristic) as a placeholder
        // because the Provider's real token count exceeded the threshold. On
        // Step 2, the raw unanchored heuristic sits well below the threshold;
        // `project_for_request` must still restore the anchored placeholder
        // before deciding whether to prune, keeping the warm KV prefix and the
        // Provider's real anchored count.
        let tools = probe_tools();
        let mut raw = vec![Message::system("system"), Message::user("go")];
        for (id, content) in [
            ("call-a", "A".repeat(400)),
            ("call-b", "B".repeat(40)),
            ("call-c", "C".repeat(40)),
            ("call-d", "D".repeat(40)),
        ] {
            raw.push(Message::assistant_with_calls(
                None,
                vec![call(id, "shell", json!({}))],
            ));
            raw.push(Message::tool_result(id, content));
        }
        let mut step1_sent = raw.clone();
        super::replace_tool_result(&mut step1_sent[3]);
        let anchor = anchor_with(8_000, &step1_sent, &[(3, PruneKind::Placeholder)]);
        let mut step2 = raw.clone();
        step2.push(Message::assistant_with_calls(
            None,
            vec![call("call-e", "shell", json!({}))],
        ));
        step2.push(Message::tool_result("call-e", "ok"));
        assert!(
            estimate_tokens(&step2, &tools) < context_threshold(11_000, 1_000).unwrap(),
            "the unanchored text heuristic stays far below the threshold"
        );
        let projection = project_for_request(&step2, &tools, Some(&anchor), 11_000, 1_000);
        assert_eq!(
            fingerprinted(&projection.messages[3]),
            anchor.prefix[3],
            "the placeholder stays pruned instead of re-expanding to raw text"
        );
        assert!(
            projection.estimate >= 8_000,
            "the Provider's anchored count is preserved: {}",
            projection.estimate
        );

        // The same applies when Step 1 clipped a long old result to head+tail
        // instead of replacing it with a placeholder.
        let mut clipped_raw = raw;
        clipped_raw[3] = Message::tool_result("call-a", "A".repeat(9_000));
        let mut clipped_sent = clipped_raw.clone();
        assert!(super::clip_tool_result(&mut clipped_sent[3]));
        let clipped_anchor = anchor_with(8_000, &clipped_sent, &[(3, PruneKind::Clipped)]);
        let mut clipped_step2 = clipped_raw;
        clipped_step2.push(Message::assistant_with_calls(
            None,
            vec![call("call-e", "shell", json!({}))],
        ));
        clipped_step2.push(Message::tool_result("call-e", "ok"));
        let clipped_projection =
            project_for_request(&clipped_step2, &tools, Some(&clipped_anchor), 11_000, 1_000);
        assert_eq!(
            fingerprinted(&clipped_projection.messages[3]),
            clipped_anchor.prefix[3],
            "the clipped result stays clipped instead of re-expanding to 9,000 chars"
        );
        assert!(clipped_projection.estimate >= 8_000);
    }

    #[test]
    fn a_restored_placeholder_still_prunes_further_when_the_step_stays_over() {
        let (_raw, tools, anchor, next) = anchored_placeholder_prompt();
        // 4,350 counted tokens plus the 27 appended reach the threshold: the
        // placeholder is restored first, and the next old result is pruned.
        let projection = project_for_request(&next, &tools, Some(&anchor), 5_400, 100);

        assert_eq!(fingerprinted(&projection.messages[3]), anchor.prefix[3]);
        assert!(
            projection.messages[5].content.as_deref().is_some_and(
                |text| text.starts_with("[tool result removed from context; call call-b")
            ),
            "the step is still over, so the next old result becomes a placeholder"
        );
        assert!(
            projection.estimate < 4_320,
            "the pressure pass ends under the threshold: {}",
            projection.estimate
        );
    }

    #[test]
    fn the_pressure_threshold_clips_old_tool_results_before_a_placeholder() {
        let tools = probe_tools();
        let raw = vec![
            Message::system("system"),
            Message::user("go"),
            Message::tool_result("call-a", "A".repeat(9_000)),
            Message::tool_result("call-b", "B".repeat(9_000)),
            Message::tool_result("call-c", "C".repeat(9_000)),
            Message::tool_result("call-d", "D".repeat(9_000)),
        ];
        // A window of 11,000 tokens with a 1,000-token output leaves 10,000
        // for input and prunes at 8,625; clipping the oldest result to
        // 4,096 + 1,024 characters is enough to fit.
        assert_eq!(context_threshold(11_000, 1_000), Some(8_625));
        assert_eq!(super::input_budget(11_000, 1_000), Some(10_000));
        let projection = project_for_request(&raw, &tools, None, 11_000, 1_000);
        assert_eq!(projection.estimate, 8_050);
        let clipped = projection.messages[2].content.as_deref().unwrap();
        assert!(clipped.starts_with(&"A".repeat(4_096)));
        assert!(clipped.ends_with(&"A".repeat(1_024)));
        assert!(clipped.contains("[... tool result middle pruned ...]"));
        assert!(!clipped.contains("read_history"));
        for (index, letter) in [(3, 'B'), (4, 'C'), (5, 'D')] {
            assert_eq!(
                projection.messages[index].content.as_deref(),
                Some(letter.to_string().repeat(9_000).as_str()),
                "the three newest results stay raw"
            );
        }
        assert_eq!(
            raw[2].content.as_deref(),
            Some("A".repeat(9_000).as_str()),
            "the raw Messages are never mutated"
        );

        // A window of 10,000 tokens with a 1,000-token output leaves 9,000 for
        // input and prunes at 7,750; the clipped result still exceeds that, so
        // the old result becomes a placeholder.
        assert_eq!(context_threshold(10_000, 1_000), Some(7_750));
        let projection = project_for_request(&raw, &tools, None, 10_000, 1_000);
        assert!(
            projection.estimate < 7_750,
            "the placeholder brings the projection under the threshold: {}",
            projection.estimate
        );
        let placeholder = projection.messages[2].content.as_deref().unwrap();
        assert!(placeholder.starts_with("[tool result removed from context; call call-a"));
        assert!(placeholder.contains(r#"read_history(call_id="call-a")"#));
        for (index, letter) in [(3, 'B'), (4, 'C'), (5, 'D')] {
            assert_eq!(
                projection.messages[index].content.as_deref(),
                Some(letter.to_string().repeat(9_000).as_str()),
                "the three newest results stay raw"
            );
        }
        assert_eq!(raw[2].content.as_deref(), Some("A".repeat(9_000).as_str()));
    }

    #[test]
    fn a_pressure_clip_inside_the_anchor_prefix_invalidates_the_anchored_count() {
        let tools = probe_tools();
        let messages = vec![
            Message::system("system"),
            Message::user("u".repeat(3_000)),
            Message::tool_result("call-a", "A".repeat(12_000)),
            Message::tool_result("call-b", "B".repeat(10)),
            Message::tool_result("call-c", "C".repeat(10)),
            Message::tool_result("call-d", "D".repeat(10)),
        ];
        let anchor = anchor_of(5_000, &messages);
        // A window of 6,000 tokens with a 5,000-token output prunes at 3,750.
        // The anchored count starts at 5,000 and clipping the old result
        // inside the prefix invalidates it, so the estimate restarts from
        // zero over the clipped projection.
        assert_eq!(context_threshold(6_000, 5_000), Some(3_750));
        let projection = project_for_request(&messages, &tools, Some(&anchor), 6_000, 5_000);
        assert!(
            projection.messages[2]
                .content
                .as_deref()
                .unwrap()
                .contains("[... tool result middle pruned ...]"),
            "the old result is clipped: {:?}",
            projection.messages[2].content
        );
        assert_eq!(
            projection.estimate,
            estimate_tokens(&projection.messages, &tools),
            "a replacement inside the prefix invalidates the anchored count"
        );
        assert_ne!(projection.estimate, 5_000);
        assert_eq!(
            messages[2].content.as_deref(),
            Some("A".repeat(12_000).as_str()),
            "the raw Messages are never mutated"
        );
    }

    #[test]
    fn tool_pruning_keeps_the_most_recent_plan_result_raw() {
        let tools = probe_tools();
        let plan_text = "plan recorded: 1/3 done";
        let messages = vec![
            Message::system("system"),
            Message::user("finish three items"),
            Message::assistant_with_calls(
                None,
                vec![call(
                    "call-plan",
                    neha::tool::PLAN,
                    json!({"entries": [{"title": "step 1", "state": "done"}]}),
                )],
            ),
            Message::tool_result("call-plan", plan_text),
            Message::tool_result("call-1", "A".repeat(12_000)),
            Message::tool_result("call-2", "B".repeat(100)),
            Message::tool_result("call-3", "C".repeat(100)),
            Message::tool_result("call-4", "D".repeat(100)),
        ];
        let projection = project_for_request(&messages, &tools, None, 1_200, 100);
        assert_eq!(
            projection.messages[3].content.as_deref(),
            Some(plan_text),
            "the newest plan tool result stays visible even when older than KEPT_TOOL_RESULTS"
        );
        assert!(
            projection.messages[4]
                .content
                .as_deref()
                .unwrap()
                .contains("tool result removed from context"),
            "ordinary old tool results are still pruned: {:?}",
            projection.messages[4].content
        );
    }
    #[test]
    fn tool_schema_units_follow_the_json_shape_and_cjk_weight() {
        fn units(parameters: serde_json::Value) -> u64 {
            super::tool_token_units(&[ToolSpec {
                name: String::new(),
                description: String::new(),
                parameters,
            }])
        }

        assert_eq!(units(json!({})), 2);
        assert_eq!(units(json!({"a": 1})), 2 + 1 + 4 + 8);
        assert_eq!(units(json!([true, null])), 2 + 5 + 4);
        assert_eq!(units(json!({"k": "中"})), 2 + 1 + 4 + 4 + 2);
        assert_eq!(units(json!({"query": "中文"})), 2 + 5 + 4 + 8 + 2);
        let tools = vec![ToolSpec {
            name: "工具".to_owned(),
            description: "run".to_owned(),
            parameters: json!({}),
        }];
        assert_eq!(
            super::tool_token_units(&tools),
            8 + 3 + 2,
            "a name and description carry the same CJK weight as a schema string"
        );
    }

    #[test]
    fn tool_schemas_are_counted_once_per_projection() {
        let tools = vec![ToolSpec {
            name: "shell".to_owned(),
            description: "run".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"command": {"type": "string"}},
                "required": ["command"],
            }),
        }];
        let mut messages = vec![Message::system("system"), Message::user("go")];
        for step in 0..8 {
            messages.push(Message::assistant_with_calls(
                None,
                vec![call(&format!("call-{step}"), "shell", json!({}))],
            ));
            messages.push(Message::tool_result(
                format!("call-{step}"),
                format!("{}{step}", "A".repeat(9_000)),
            ));
        }
        let before = super::TOOL_SCHEMA_PASSES.with(std::cell::Cell::get);
        let projection = super::project_for_request(&messages, &tools, None, 3_000, 500);
        let passes = super::TOOL_SCHEMA_PASSES.with(std::cell::Cell::get) - before;

        assert_eq!(
            passes, 1,
            "one pass counts the tool schemas for the whole projection"
        );
        assert!(
            projection.pruned.len() >= 2,
            "the projection pruned several old results: {:?}",
            projection.pruned
        );
    }

    #[test]
    fn an_anchored_projection_counts_only_the_messages_after_its_prefix() {
        let tools = probe_tools();
        let mut messages = vec![Message::system("system"), Message::user("go")];
        for step in 0..6 {
            messages.push(Message::assistant_with_calls(
                None,
                vec![call(&format!("call-{step}"), "shell", json!({}))],
            ));
            messages.push(Message::tool_result(
                format!("call-{step}"),
                format!("{}{step}", "A".repeat(2_000)),
            ));
        }
        let first = project(&messages, &tools, None, 100_000, 1_000);
        let anchor = Anchor {
            tokens: first.estimate,
            prefix: first.messages.iter().map(fingerprinted).collect(),
            pruned_state: first.pruned,
        };
        // The next step appends one assistant call and its tool result.
        messages.push(Message::assistant_with_calls(
            None,
            vec![call("call-next", "shell", json!({}))],
        ));
        messages.push(Message::tool_result("call-next", "ok"));

        let before_units = super::MESSAGE_UNIT_COUNTS.with(std::cell::Cell::get);
        let before_passes = super::TOOL_SCHEMA_PASSES.with(std::cell::Cell::get);
        let anchored = project_for_request(&messages, &tools, Some(&anchor), 100_000, 1_000);
        let units = super::MESSAGE_UNIT_COUNTS.with(std::cell::Cell::get) - before_units;
        let passes = super::TOOL_SCHEMA_PASSES.with(std::cell::Cell::get) - before_passes;
        assert_eq!(
            units, 2,
            "an anchored step counts only the appended Messages"
        );
        assert_eq!(
            passes, 0,
            "the Provider's anchored count already covers the tool schemas"
        );

        let (reference_messages, reference_estimate) =
            reference_project_for_request(&messages, &tools, Some(&anchor), 100_000, 1_000);
        assert_eq!(anchored.messages, reference_messages);
        assert_eq!(anchored.estimate, reference_estimate);
    }

    #[test]
    fn an_edit_inside_the_anchored_prefix_counts_it_once_and_drops_the_anchor() {
        let tools = probe_tools();
        let messages = vec![
            Message::system("system"),
            Message::user("go"),
            Message::tool_result("call-a", "A".repeat(12_000)),
            Message::tool_result("call-b", "B".repeat(10)),
            Message::tool_result("call-c", "C".repeat(10)),
            Message::tool_result("call-d", "D".repeat(10)),
        ];
        let first = project(&messages, &tools, None, 100_000, 1_000);
        let anchor = Anchor {
            tokens: first.estimate,
            prefix: first.messages.iter().map(fingerprinted).collect(),
            pruned_state: first.pruned,
        };
        // A small window clips the old result at index 2, inside the anchored
        // prefix: the Provider's count no longer describes the request and the
        // projection is counted from zero once, including the tool schemas.
        let (window, max_output) = (2_000, 200);
        let before_units = super::MESSAGE_UNIT_COUNTS.with(std::cell::Cell::get);
        let before_passes = super::TOOL_SCHEMA_PASSES.with(std::cell::Cell::get);
        let anchored = project_for_request(&messages, &tools, Some(&anchor), window, max_output);
        let units = super::MESSAGE_UNIT_COUNTS.with(std::cell::Cell::get) - before_units;
        let passes = super::TOOL_SCHEMA_PASSES.with(std::cell::Cell::get) - before_passes;
        assert_eq!(
            passes, 1,
            "the invalidated anchor counts the tool schemas once"
        );
        assert_eq!(
            units,
            messages.len(),
            "the prefix is recounted exactly once"
        );
        assert!(
            anchored.pruned.contains_key(&2),
            "the edit landed inside the anchored prefix: {:?}",
            anchored.pruned
        );

        let (reference_messages, reference_estimate) =
            reference_project_for_request(&messages, &tools, Some(&anchor), window, max_output);
        assert_eq!(anchored.messages, reference_messages);
        assert_eq!(anchored.estimate, reference_estimate);
    }

    #[test]
    fn a_pruning_pass_counts_each_message_instead_of_recounting_the_projection() {
        let tools = probe_tools();
        let mut messages = vec![Message::system("system"), Message::user("go")];
        for step in 0..12 {
            messages.push(Message::assistant_with_calls(
                None,
                vec![call(&format!("call-{step}"), "shell", json!({}))],
            ));
            messages.push(Message::tool_result(
                format!("call-{step}"),
                format!("{}{step}", "A".repeat(10_000)),
            ));
        }
        let before_units = super::MESSAGE_UNIT_COUNTS.with(std::cell::Cell::get);
        let projection = super::project_for_request(&messages, &tools, None, 2_000, 200);
        let units = super::MESSAGE_UNIT_COUNTS.with(std::cell::Cell::get) - before_units;
        let pruned = projection.pruned.len();

        assert!(
            pruned >= 5,
            "the pass pruned several results: {:?}",
            projection.pruned
        );
        assert!(
            units <= messages.len() + 2 * pruned,
            "counted {units} Message units for {} messages and {pruned} pruned results",
            messages.len()
        );
        assert!(
            units < messages.len() * 4,
            "a full recount after every edit would count far more: {units}"
        );
    }

    #[test]
    fn incremental_estimates_match_a_full_recount_across_a_run() {
        let tools = vec![
            ToolSpec {
                name: "shell".to_owned(),
                description: "Run a command.".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {"command": {"type": "string"}},
                    "required": ["command"],
                }),
            },
            ToolSpec {
                name: "read_file".to_owned(),
                description: "Read a file.".to_owned(),
                parameters: json!({}),
            },
        ];
        let (window, max_output) = (12_000, 2_000);
        let mut messages = vec![Message::system("system"), Message::user("go")];
        let mut anchor: Option<Anchor> = None;
        for step in 0..20 {
            messages.push(Message::assistant_with_calls(
                None,
                vec![call(
                    &format!("call-{step}"),
                    "shell",
                    json!({"command": step}),
                )],
            ));
            let content = match step % 4 {
                0 => format!("{}{step}", "A".repeat(12_000)),
                1 => format!("{}{step}", "B".repeat(9_000)),
                2 => format!("ok {step}"),
                _ => format!("{}{step}", "C".repeat(4_000)),
            };
            messages.push(Message::tool_result(format!("call-{step}"), content));
            if step % 5 == 4 {
                messages.push(Message::user(format!("continue {step}")));
            }
            let projection =
                project_for_request(&messages, &tools, anchor.as_ref(), window, max_output);
            let (reference_messages, reference_estimate) = reference_project_for_request(
                &messages,
                &tools,
                anchor.as_ref(),
                window,
                max_output,
            );

            assert_eq!(
                projection.messages, reference_messages,
                "step {step} Messages stay byte-identical to a full recount"
            );
            assert_eq!(
                projection.estimate, reference_estimate,
                "step {step} estimate matches a full recount"
            );
            // The Provider's count for what the request sent becomes the next
            // anchor; the raw history still holds the original tool results.
            anchor = Some(Anchor {
                tokens: projection.estimate + 7,
                prefix: projection.messages.iter().map(fingerprinted).collect(),
                pruned_state: projection.pruned,
            });
        }
        assert!(
            anchor
                .as_ref()
                .is_some_and(|anchor| !anchor.pruned_state.is_empty()),
            "the run exercised anchored pruning"
        );
    }

    /// The pre-incremental projection: re-counts every Message and tool schema
    /// from scratch after every pruning edit. The equivalence tests compare
    /// the incremental projection against this full recount.
    fn reference_project_for_request(
        messages: &[Message],
        tools: &[ToolSpec],
        anchor: Option<&Anchor>,
        context_window: u32,
        max_output: u32,
    ) -> (Vec<Message>, u32) {
        let (mut projection, mut estimate) = reference_projection_of(messages, tools, anchor);
        if let Some(threshold) = context_threshold(context_window, max_output)
            && estimate >= threshold
        {
            let old = super::old_tool_result_indices(&projection, super::KEPT_TOOL_RESULTS);
            if !old.is_empty() {
                let mut clipped = false;
                for &index in &old {
                    clipped |= super::clip_tool_result(&mut projection[index]);
                }
                if clipped {
                    estimate = reference_estimate_projection(&projection, tools, anchor);
                }
                if !clipped || estimate >= threshold {
                    let target =
                        u32::try_from(u64::from(threshold) * super::PRUNE_HYSTERESIS_PERCENT / 100)
                            .unwrap_or(threshold)
                            .max(1)
                            .min(threshold);
                    for &index in &old {
                        super::replace_tool_result(&mut projection[index]);
                        estimate = reference_estimate_projection(&projection, tools, anchor);
                        if estimate < target {
                            break;
                        }
                    }
                }
            }
        }
        if let Some(budget) = super::input_budget(context_window, max_output)
            && estimate >= budget
        {
            for index in super::old_tool_result_indices(&projection, super::KEPT_TOOL_RESULTS) {
                super::replace_tool_result(&mut projection[index]);
                estimate = reference_estimate_projection(&projection, tools, anchor);
                if estimate < budget {
                    break;
                }
            }
        }

        (projection, estimate)
    }

    /// Restores and estimates one candidate the way the full recount did.
    fn reference_projection_of(
        messages: &[Message],
        tools: &[ToolSpec],
        anchor: Option<&Anchor>,
    ) -> (Vec<Message>, u32) {
        let mut projection = messages.to_vec();
        if anchor.is_some() {
            for index in super::old_tool_result_indices(&projection, super::KEPT_TOOL_RESULTS) {
                let placeholder = anchor.is_some_and(|anchor| {
                    anchor.prefix.get(index).is_some_and(|sent| {
                        let mut candidate = projection[index].clone();
                        super::replace_tool_result(&mut candidate);
                        *sent == fingerprinted(&candidate)
                    })
                });
                if placeholder {
                    super::replace_tool_result(&mut projection[index]);
                    continue;
                }
                let clipped = anchor.is_some_and(|anchor| {
                    anchor.prefix.get(index).is_some_and(|sent| {
                        let mut candidate = projection[index].clone();
                        super::clip_tool_result(&mut candidate)
                            && *sent == fingerprinted(&candidate)
                    })
                });
                if clipped {
                    super::clip_tool_result(&mut projection[index]);
                }
            }
        }
        let estimate = reference_estimate_projection(&projection, tools, anchor);

        (projection, estimate)
    }

    /// Reuses the Provider's count while the prefix matches, else counts all.
    fn reference_estimate_projection(
        messages: &[Message],
        tools: &[ToolSpec],
        anchor: Option<&Anchor>,
    ) -> u32 {
        match anchor.filter(|anchor| super::prefix_matches(&anchor.prefix, messages)) {
            Some(anchor) => anchor
                .tokens
                .saturating_add(super::tokens_of(super::token_units_of(
                    &messages[anchor.prefix.len()..],
                ))),
            None => estimate_tokens(messages, tools),
        }
    }
    #[test]
    fn placeholder_pruning_uses_hysteresis_so_adjacent_steps_keep_the_anchor() {
        let tools = probe_tools();
        // Window 2,000, max_output 200 -> input_budget 1,800, threshold 1,550,
        // hysteresis target 85% = 1,317. Five old tool results of 800 chars
        // (~200 tokens each) plus three kept results of 1,000 chars (~250 each)
        // put the raw prompt at ~1,750 tokens (above 1,550).
        let threshold = context_threshold(2_000, 200).unwrap();
        let target = u32::try_from(u64::from(threshold) * 85 / 100).unwrap();
        let mut messages = vec![Message::system("system"), Message::user("go")];
        for id in ["call-1", "call-2", "call-3", "call-4", "call-5"] {
            messages.push(Message::tool_result(id, "a".repeat(800)));
        }
        for id in ["call-6", "call-7", "call-8"] {
            messages.push(Message::tool_result(id, "b".repeat(1_000)));
        }
        let step1 = project_for_request(&messages, &tools, None, 2_000, 200);
        assert!(
            step1.estimate < target,
            "once triggered, pruning drops below the hysteresis target ({target}): {}",
            step1.estimate
        );
        let anchor = Anchor {
            tokens: step1.estimate,
            prefix: step1.messages.iter().map(fingerprinted).collect(),
            pruned_state: step1.pruned,
        };

        // Appending one small tool step stays under the pressure threshold, so
        // the anchored prefix stays intact without another rewrite.
        messages.push(Message::tool_result("call-9", "c".repeat(400)));
        let step2 = project_for_request(&messages, &tools, Some(&anchor), 2_000, 200);
        assert!(
            step2.estimate < threshold,
            "adjacent step remains under threshold ({threshold}): {}",
            step2.estimate
        );
        for (index, expected) in anchor.prefix.iter().enumerate() {
            assert_eq!(
                fingerprinted(&step2.messages[index]),
                *expected,
                "message {index} keeps its anchored fingerprint on the next step"
            );
        }
    }

    #[test]
    fn stage_5_halves_assistant_narration_carrying_tool_calls_without_touching_calls() {
        let tools = probe_tools();
        let mut messages = vec![Message::system("system"), Message::user("start")];
        for index in 0..8 {
            messages.push(Message::assistant_with_calls(
                Some(format!("step {index}: {}", "n".repeat(4_000))),
                vec![call(
                    &format!("call-{index}"),
                    "shell",
                    json!({"command": "echo ok"}),
                )],
            ));
            messages.push(Message::tool_result(format!("call-{index}"), "ok"));
        }
        let mut projection = project(&messages, &tools, None, 1_000_000, 1_000);
        let (sent_chars, sent_pic_bytes) = super::projection_chars_and_picture_bytes(&projection);
        let sent_estimate = projection.estimate;

        let changed = super::slim_for_overflow_for_budget(
            &mut projection,
            &tools,
            Some(3_000),
            sent_chars,
            sent_pic_bytes,
            sent_estimate,
            false,
        );
        assert!(changed);
        assert!(
            projection.estimate < 3_000,
            "Stage 5 halves Assistant narration even when tool_calls are present: {}",
            projection.estimate
        );
        for index in 0..8 {
            let assistant = &projection.messages[2 + index * 2];
            assert_eq!(assistant.tool_calls.len(), 1);
            assert_eq!(assistant.tool_calls[0].id, format!("call-{index}"));
        }
    }

    #[test]
    fn clip_overflow_tool_result_never_grows_on_long_call_id() {
        let mut msg = Message::tool_result("x".repeat(500), "y".repeat(4_700));
        assert!(
            !super::clip_overflow_tool_result(&mut msg),
            "clipping must not replace a tool result with a longer clipped form"
        );
    }
}
