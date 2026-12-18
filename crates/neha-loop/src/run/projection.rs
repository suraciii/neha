//! Projects a run's history into the Messages one Model request sends.

use neha::usage::Usage;

use crate::model::{Message, Role, ToolSpec};

use super::Compaction;

/// The tokens one request may spend on input before it must be trimmed.
///
/// A window that cannot hold its own maximum output leaves no room for input,
/// so no conversation can be trimmed into it.
fn input_budget(context_window: u32, max_output: u32) -> Option<u32> {
    if context_window == 0 || context_window <= max_output {
        return None;
    }

    Some(context_window - max_output)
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
    let mut chars = message.content.as_deref().map_or(0, text_chars);
    chars = chars.saturating_add(message.tool_call_id.as_deref().map_or(0, text_chars));
    for call in &message.tool_calls {
        chars = chars
            .saturating_add(text_chars(&call.id))
            .saturating_add(text_chars(&call.name))
            .saturating_add(text_chars(&call.arguments));
    }

    chars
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
fn message_token_units(message: &Message) -> u64 {
    let mut units = message.content.as_deref().map_or(0, text_token_units);
    units = units.saturating_add(message.tool_call_id.as_deref().map_or(0, text_token_units));
    for call in &message.tool_calls {
        units = units
            .saturating_add(text_token_units(&call.id))
            .saturating_add(text_token_units(&call.name))
            .saturating_add(text_token_units(&call.arguments));
    }

    units
}

/// Token-estimation units for a slice of Messages.
fn token_units_of(messages: &[Message]) -> u64 {
    messages.iter().map(message_token_units).sum()
}

/// Token-estimation units for the tool schemas a request carries.
fn tool_token_units(tools: &[ToolSpec]) -> u64 {
    tools
        .iter()
        .map(|tool| {
            text_token_units(&tool.name)
                .saturating_add(text_token_units(&tool.description))
                .saturating_add(text_token_units(&tool.parameters.to_string()))
        })
        .sum()
}

/// The tokens a count of estimation units costs, at four units per token.
fn tokens_of(units: u64) -> u32 {
    u32::try_from(units / 4).unwrap_or(u32::MAX)
}

/// Estimates the tokens a request costs, weighting wide CJK characters at one
/// token each and other characters at four characters per token.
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

/// The token budget above which a conversation compacts.
///
/// A window with no headroom over its own maximum output compacts at its
/// input budget; otherwise the budget is the smaller of 80% of the window and
/// the window minus the maximum output minus the 65536-token reserve. `None`
/// means the window cannot hold its own maximum output, so there is no input
/// space to compact into and the request is not compacted.
#[must_use]
pub fn context_threshold(context_window: u32, max_output: u32) -> Option<u32> {
    let budget = input_budget(context_window, max_output)?;
    let headroom = max_output.saturating_add(65_536);
    if context_window <= headroom {
        return Some(budget);
    }
    let eighty_percent = u32::try_from(u64::from(context_window) * 4 / 5).unwrap_or(u32::MAX);

    Some(eighty_percent.min(context_window - headroom))
}

/// Whether a run may compact at all in this window.
///
/// An unknown window may still be too small for the request the Provider
/// refused, so the run makes one cut and compares the result. A known window
/// that cannot hold its own maximum output has no input space to compact
/// into: a Provider error then ends the run unchanged.
pub(super) fn may_compact(context_window: u32, max_output: u32) -> bool {
    context_window == 0 || context_threshold(context_window, max_output).is_some()
}

/// The Provider's own count of the last request, and the exact prefix it sent.
///
/// The prefix is fingerprinted, not counted: the loop's raw Messages keep the
/// original tool results while a request replaces the old ones with
/// placeholders, so the same length can cover different text.
#[derive(Clone)]
pub(super) struct Anchor {
    /// The input tokens the Provider reported for that request.
    pub(super) tokens: u32,
    /// One fingerprint per Message that request sent, in order.
    pub(super) prefix: Vec<Fingerprint>,
}

/// One Message's identity in a request prefix: its role, size, and content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fingerprint {
    role: u8,
    chars: u64,
    hash: u64,
}

/// Returns the identity of one Message as a request prefix entry.
///
/// A tool result is identified by its call identifier as well as its text, so
/// an original result and the placeholder that replaces it never look alike.
pub(super) fn fingerprinted(message: &Message) -> Fingerprint {
    use std::hash::{Hash as _, Hasher as _};

    let role = match message.role {
        Role::System => 0,
        Role::User => 1,
        Role::Assistant => 2,
        Role::Tool => 3,
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    message.content.hash(&mut hasher);
    message.tool_call_id.hash(&mut hasher);
    for call in &message.tool_calls {
        call.id.hash(&mut hasher);
        call.name.hash(&mut hasher);
        call.arguments.hash(&mut hasher);
    }

    Fingerprint {
        role,
        chars: message_chars(message),
        hash: hasher.finish(),
    }
}

/// Whether one request prefix matches the fingerprinted prefix of the last one.
fn prefix_matches(prefix: &[Fingerprint], messages: &[Message]) -> bool {
    prefix.len() <= messages.len()
        && prefix
            .iter()
            .zip(messages)
            .all(|(fingerprint, message)| *fingerprint == fingerprinted(message))
}

/// Estimates one candidate projection against the Provider's last count.
///
/// The anchor covers the prefix of the request the Provider counted. While the
/// candidate's own prefix still matches that fingerprint, its count plus the
/// characters after the prefix is reused; once a replacement lands inside the
/// prefix, the count starts from zero over the candidate. The tool schemas are
/// already inside the anchored count, so the anchored branch adds only the
/// text the Provider never saw.
fn estimate_projection(projection: &[Message], tools: &[ToolSpec], anchor: Option<&Anchor>) -> u32 {
    match anchor.filter(|anchor| prefix_matches(&anchor.prefix, projection)) {
        Some(anchor) => anchor.tokens.saturating_add(tokens_of(token_units_of(
            &projection[anchor.prefix.len()..],
        ))),
        None => estimate_tokens(projection, tools),
    }
}

/// The Messages one request sends, and the estimate that decided them.
pub(super) struct Projection {
    /// The Messages after the system Message.
    pub(super) messages: Vec<Message>,
    /// The tokens the projection is estimated to cost.
    pub(super) estimate: u32,
}

/// The largest number of tool results a projection keeps raw.
pub const KEPT_TOOL_RESULTS: usize = 3;

/// The text a pruned tool result carries: it names the call it answered and
/// the tool that reads the original back.
const PRUNED_TOOL_RESULT: &str = "tool result removed from context; call ";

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
    let mut projection = messages.to_vec();
    // The Provider's count covers the request it saw, placeholders included.
    // It is reused only while the candidate projection's prefix is
    // byte-for-byte what that request sent; otherwise the estimate starts
    // from the current text. The check runs on the candidate, not the raw
    // Messages: a trim can restore the exact placeholder prefix the Provider
    // counted, and then the count still covers it.
    let mut estimate = estimate_projection(&projection, tools, anchor);
    let Some(budget) = input_budget(context_window, max_output) else {
        return Projection {
            messages: projection,
            estimate,
        };
    };
    if estimate < budget {
        return Projection {
            messages: projection,
            estimate,
        };
    }
    // The three most recent results always stay; the older ones become
    // placeholders, oldest first, until the input fits its budget. A replaced
    // prefix invalidates the anchor, so the estimate restarts over the
    // projection.
    let results: Vec<usize> = projection
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == Role::Tool)
        .map(|(index, _)| index)
        .collect();
    let Some(removable) = results.len().checked_sub(KEPT_TOOL_RESULTS) else {
        return Projection {
            messages: projection,
            estimate,
        };
    };
    for &index in &results[..removable] {
        let call = projection[index].tool_call_id.clone().unwrap_or_default();
        projection[index].content = Some(format!(
            "[{PRUNED_TOOL_RESULT}{call} — use read_history(call_id=\"{call}\") if you need it again]"
        ));
        // A picture is part of the result's body: a pruned result drops it
        // with the text, so an old screenshot costs nothing in the request.
        projection[index].pictures.clear();
        // A replacement after the anchored prefix keeps the Provider's count;
        // one inside it invalidates the anchor, and the candidate is counted
        // from zero again.
        estimate = estimate_projection(&projection, tools, anchor);
        if estimate < budget {
            break;
        }
    }

    Projection {
        messages: projection,
        estimate,
    }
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
    use serde_json::json;

    use super::{
        Anchor, chars_of, context_threshold, estimate_tokens, fingerprinted, message_chars, project,
    };
    use crate::model::{Message, ToolCall, ToolSpec};

    fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.to_string(),
        }
    }

    #[test]
    fn the_context_threshold_keeps_the_output_and_reserve_it_needs() {
        // A large window compacts at 80% or at the window minus its output and
        // the 65536-token reserve, whichever is smaller.
        assert_eq!(context_threshold(200_000, 8_192), Some(126_272));
        assert_eq!(context_threshold(1_000_000, 8_192), Some(800_000));
        // A window that cannot hold its own maximum output has no input room,
        // so there is nothing to compact into.
        assert_eq!(context_threshold(100, 200), None);
        // A window with no headroom over the reserve compacts at its input
        // budget.
        assert_eq!(context_threshold(1_000, 100), Some(900));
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
        // A window of 6,900 tokens with a 5,000-token output leaves 1,900 for
        // input.
        let (window, max_output) = (6_900, 5_000);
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
        let anchor = Anchor {
            tokens: 36,
            prefix: first.messages.iter().map(fingerprinted).collect(),
        };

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
        let anchor = Anchor {
            tokens: 100,
            prefix: messages.iter().map(fingerprinted).collect(),
        };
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
        // the step is over its 1,900-token compaction threshold. Counting the
        // whole text from zero again would hide the overage.
        let tools = probe_tools();
        let mut messages = vec![Message::system("system"), Message::user("go")];
        let anchor = Anchor {
            tokens: 1_800,
            prefix: messages.iter().map(fingerprinted).collect(),
        };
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
            projection.estimate > 1_900,
            "the 1,900-token compaction threshold sees the step as over"
        );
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
        let anchor = Anchor {
            tokens: 5_000,
            prefix: messages.iter().map(fingerprinted).collect(),
        };
        let projection = project(&messages, &tools, Some(&anchor), 6_900, 5_000);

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
        // 4,377 tokens: over the 4,364-token threshold. Counting the whole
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
        // The first step's raw text is over the 69,900-token input budget, so
        // its oldest result becomes a placeholder.
        let first = project(&raw, &tools, None, 70_000, 100);
        assert!(
            first.messages[3]
                .content
                .as_deref()
                .unwrap()
                .contains("call call-a"),
            "{:?}",
            first.messages[3].content
        );
        let anchor = Anchor {
            tokens: 4_350,
            prefix: first.messages.iter().map(fingerprinted).collect(),
        };

        // The step appends one more call and result after the sent prefix.
        let mut next = raw;
        next.push(Message::assistant_with_calls(
            None,
            vec![call("call-e", "shell", json!({}))],
        ));
        next.push(Message::tool_result("call-e", "e".repeat(89)));
        let second = project(&next, &tools, Some(&anchor), 70_000, 100);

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
        assert_eq!(context_threshold(70_000, 100), Some(4_364));
        assert_eq!(
            second.estimate, 4_377,
            "the Provider's count plus the 27 appended tokens"
        );
        assert!(
            second.estimate > 4_364,
            "the step is over the compaction threshold"
        );
        assert_eq!(
            estimate_tokens(&second.messages, &tools),
            1_083,
            "counting the whole text from zero would hide the overage"
        );
    }
}
