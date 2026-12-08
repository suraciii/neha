//! Redaction of every secret a Run records.
//!
//! One [`Scrubbed`] rule removes the run token, the MCP credential, and every
//! Vault value an action carries from text, bytes, and Cards, in their plain
//! and encoded forms. The Computer adapter and the command surface share this
//! rule, so a secret never enters the record under a second spelling.

use std::collections::HashSet;

use base64::Engine as _;
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
    URL_SAFE as BASE64_URL_SAFE, URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD,
};
use neha::id::Id;
use neha::record::{APP_CARD_KIND, CardData};
use neha_computer::{ActionResult, ActionStatus, ToolOutput};
use neha_loop::model::ReasoningCapture;
use serde_json::Value;

use crate::commands::{VAULT_WITHHELD_FAILURE, VAULT_WITHHELD_SUCCESS};
use crate::store::{MAX_REASONING_BYTES, MAX_REASONING_PREVIEW_CHARS, ReasoningRow};

/// The beginning of an overlong reasoning text that is kept.
const REASONING_HEAD_BYTES: usize = 16 * 1024;
/// The end of an overlong reasoning text that is kept.
const REASONING_TAIL_BYTES: usize = 48 * 1024;

/// Builds the bounded row stored for one normalized Provider capture.
///
/// This entry point is for text that has already been redacted. A Run uses
/// [`reasoning_row_with`] so the final stored text and preview are checked too.
pub(crate) fn reasoning_row(capture: ReasoningCapture) -> ReasoningRow {
    reasoning_row_with(
        capture,
        Scrubbed {
            token: None,
            values: &[],
        },
    )
}

/// Builds the bounded row stored for one Provider capture and its scrubber.
///
/// NUL is replaced before any length is counted. Redaction runs before
/// truncation and again on both final strings: joining the head and tail, or
/// folding preview whitespace, can otherwise assemble a secret that was split
/// in the Provider's text. A capture that changes on that final pass is
/// withheld whole rather than risking a larger replacement or a partial erase.
pub(crate) fn reasoning_row_with(
    capture: ReasoningCapture,
    scrubbed: Scrubbed<'_>,
) -> ReasoningRow {
    let ReasoningCapture { text, redacted } = capture;
    let Some(text) = text else {
        return hidden_reasoning_row(redacted);
    };
    let text = normalize_reasoning_text(&scrubbed.text(&text));
    let (text, omitted_bytes) = truncate_reasoning(text);
    let preview = reasoning_preview(&text);
    if scrubbed.text(&text) != text || scrubbed.text(&preview) != preview {
        return hidden_reasoning_row(redacted);
    }
    let text_bytes = text.len() as u64;
    ReasoningRow {
        text: Some(text),
        preview,
        text_bytes,
        omitted_bytes,
        redacted,
    }
}

fn hidden_reasoning_row(redacted: bool) -> ReasoningRow {
    ReasoningRow {
        text: None,
        preview: String::new(),
        text_bytes: 0,
        omitted_bytes: 0,
        redacted,
    }
}

/// Makes Provider text safe for PostgreSQL's TEXT columns without counting the
/// replacement as part of the original capture.
fn normalize_reasoning_text(text: &str) -> String {
    if text.contains('\0') {
        text.replace('\0', " ")
    } else {
        text.to_owned()
    }
}

/// Keeps a bounded head and tail without adding bytes to the stored text.
fn truncate_reasoning(text: String) -> (String, u64) {
    if text.len() <= MAX_REASONING_BYTES {
        return (text, 0);
    }
    let head_end = floor_boundary(&text, REASONING_HEAD_BYTES);
    let tail_start = ceil_boundary(&text, text.len() - REASONING_TAIL_BYTES);
    let omitted_bytes = (tail_start - head_end) as u64;
    let mut kept = String::with_capacity(MAX_REASONING_BYTES);
    kept.push_str(&text[..head_end]);
    kept.push_str(&text[tail_start..]);
    (kept, omitted_bytes)
}

/// Returns the first nonempty paragraph as one whitespace-folded line.
fn reasoning_preview(text: &str) -> String {
    let mut paragraph = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.extend(line.chars().map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        }));
    }
    paragraph
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_REASONING_PREVIEW_CHARS)
        .collect()
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// Returns one text with the MCP credential and the run's Vault values
/// removed, in one pass.
pub(crate) fn scrubbed_credential_text(
    text: &str,
    credential: &str,
    scrubbed: Scrubbed<'_>,
) -> String {
    scrubbed.text_with(text, (!credential.is_empty()).then_some(credential))
}

/// Replaces one run's token and Vault values in a Computer action's result.
///
/// It uses the same [`Scrubbed::text`] rule every recorded path uses, so a
/// test that wraps a runtime without a Space holds the run's own
/// implementation.
pub(crate) fn redacted_result(
    mut result: neha_computer::ActionResult,
    scrubbed: Scrubbed<'_>,
) -> neha_computer::ActionResult {
    result.output.text = scrubbed.text(&result.output.text);
    if let Some(error) = &mut result.error {
        *error = scrubbed.text(error);
    }
    let complete_shell = result
        .output
        .shell
        .as_ref()
        .is_some_and(|shell| shell.stdout_complete);
    if !complete_shell {
        result.output.shell = None;
    } else if let Some(shell) = result.output.shell.as_mut() {
        // Fingerprint the redacted stdout, never the secret-bearing bytes
        // or their digest. Redaction is deterministic, so unchanged output
        // keeps a stable fingerprint without recording a secret hash.
        let redacted = scrubbed.text(&shell.stdout);
        shell.stdout_sha256 = crate::blobs::digest(redacted.as_bytes());
        let display = neha_computer::output::truncate(redacted);
        shell.stdout_truncated = display.truncated;
        shell.stdout = display.text;
    }

    result
}

/// Replaces one action's result with a value-free one of the same status.
///
/// Used when the action may have printed a Vault value the Space can no longer
/// name: scrubbing cannot remove bytes it cannot find, so the output and the
/// error are withheld instead. The status is kept, so the loop still knows
/// whether the action succeeded; only the text changes.
pub(super) fn withheld_vault_result(
    result: neha_computer::ActionResult,
) -> neha_computer::ActionResult {
    match result.status {
        ActionStatus::Succeeded => {
            ActionResult::succeeded(ToolOutput::full(VAULT_WITHHELD_SUCCESS))
        }
        status => ActionResult {
            status,
            output: ToolOutput::full(VAULT_WITHHELD_FAILURE),
            error: Some(VAULT_WITHHELD_FAILURE.to_owned()),
        },
    }
}

/// Serializes one JSON value with every decoded string redacted.
///
/// The strings are redacted before they are serialized: a credential or a
/// Vault value that JSON escapes would not match once quoted, and the Model
/// reads the serialized block.
pub(crate) fn serialized_redacted(
    value: &Value,
    credential: &str,
    scrubbed: Scrubbed<'_>,
) -> String {
    serde_json::to_string(&scrubbed_credential_json(
        value.clone(),
        credential,
        scrubbed,
    ))
    .unwrap_or_default()
}

/// Returns a decoded JSON value with its strings redacted of the MCP credential
/// and the run's Vault values.
///
/// A Card never holds either, whatever a server put into the tool's answer: a
/// string is replaced, and so is an object's key. The replacement runs over the
/// decoded text, so a value JSON would escape is still found. A scalar that is
/// not a string is redacted by its textual form: a server can echo a numeric
/// secret (a PIN) as a number instead.
fn scrubbed_credential_json(value: Value, credential: &str, scrubbed: Scrubbed<'_>) -> Value {
    match value {
        Value::String(text) => Value::String(scrubbed_credential_text(&text, credential, scrubbed)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| scrubbed_credential_json(item, credential, scrubbed))
                .collect(),
        ),
        Value::Object(entries) => Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| {
                    (
                        scrubbed_credential_text(&key, credential, scrubbed),
                        scrubbed_credential_json(value, credential, scrubbed),
                    )
                })
                .collect(),
        ),
        Value::Number(number) => scrubbed_scalar(
            number.to_string(),
            Value::Number(number),
            credential,
            scrubbed,
        ),
        Value::Bool(flag) => {
            scrubbed_scalar(flag.to_string(), Value::Bool(flag), credential, scrubbed)
        }
        Value::Null => scrubbed_scalar("null".to_owned(), Value::Null, credential, scrubbed),
    }
}

/// Redacts one JSON scalar by its textual form.
///
/// A scalar keeps its type when its text carries no secret; otherwise it
/// becomes the marker string, so every reader of the Card sees the refusal the
/// same way.
fn scrubbed_scalar(text: String, value: Value, credential: &str, scrubbed: Scrubbed<'_>) -> Value {
    if scrubbed_credential_text(&text, credential, scrubbed) == text {
        value
    } else {
        Value::String("[redacted]".to_owned())
    }
}

/// Builds the app Card one accepted answer shows.
///
/// Every string the record keeps goes through the run's scrubber: the tool's
/// arguments, the answer's raw result, and the policy. The credential is
/// removed as it always was. The Card names the server that made it, so a
/// client can relay the app's calls, and the permissions the server's resource
/// declared, which the Space already limited to the ones it understands.
pub(crate) fn scrubbed_app_card(
    arguments: &Value,
    raw: &Value,
    credential: &str,
    csp: &str,
    scrubbed: Scrubbed<'_>,
    server: Id,
    permissions: &[String],
) -> CardData {
    let input = scrubbed_credential_json(arguments.clone(), credential, scrubbed);
    let result = scrubbed_credential_json(raw.clone(), credential, scrubbed);
    CardData {
        kind: APP_CARD_KIND.to_owned(),
        file: Some(Id::new()),
        input: matches!(input, Value::Object(_) | Value::Array(_) | Value::Null).then_some(input),
        result: Some(result),
        csp: Some(scrubbed_credential_text(csp, credential, scrubbed)),
        server: Some(server),
        permissions: (!permissions.is_empty()).then(|| permissions.to_vec()),
        question: None,
        task: None,
    }
}

/// Whether one MCP content block hides an attached Vault value in bytes the
/// record would keep even after its strings are redacted.
///
/// A text block is redacted as text. An image's bytes, an audio payload, and a
/// resource's blob are opaque: the decoded bytes are searched for the plain
/// value and for the encoded forms an answer may carry.
pub(crate) fn content_carries_vault(content: &crate::mcp::McpContent, values: &[String]) -> bool {
    let forms = distinct_forms(values);
    match content {
        crate::mcp::McpContent::Image { media_type, data } => {
            text_carries_forms(media_type, &forms) || bytes_carry_forms(data, &forms)
        }
        crate::mcp::McpContent::Audio { data, .. } => base64_carries_forms(data, &forms),
        crate::mcp::McpContent::Resource {
            blob: Some(blob), ..
        } => base64_carries_forms(blob, &forms),
        crate::mcp::McpContent::Text(_)
        | crate::mcp::McpContent::Resource { blob: None, .. }
        | crate::mcp::McpContent::Other(_) => false,
    }
}

/// Whether decoded bytes spell any of the forms somewhere in them.
fn bytes_carry_forms(bytes: &[u8], forms: &[String]) -> bool {
    forms.iter().any(|form| {
        !form.is_empty()
            && bytes
                .windows(form.len())
                .any(|window| window == form.as_bytes())
    })
}

/// Whether one base64 payload decodes to bytes that spell any of the forms.
///
/// The MCP wire carries standard base64, so a payload is read exactly as the
/// client reads one; a string that is not base64 hides nothing recoverable.
fn base64_carries_forms(payload: &str, forms: &[String]) -> bool {
    forms
        .iter()
        .any(|form| crate::mcp::base64_carries_credential(payload, form))
}

/// Whether a plain string spells any of the forms.
pub(super) fn text_carries_forms(text: &str, forms: &[String]) -> bool {
    forms
        .iter()
        .any(|form| !form.is_empty() && text.contains(form))
}

/// Whether a value a Card carries still holds the credential.
///
/// [`scrubbed_credential_json`] replaces the literal token in every string, so
/// the only form a server can leave is an encoded one: a string that is
/// standard base64 is decoded exactly as the MCP client decodes a payload, and
/// its bytes are searched for the credential. Ordinary text that is not base64
/// carries nothing this can recover.
pub(crate) fn carries_credential(value: &Value, credential: &str) -> bool {
    match value {
        Value::String(text) => crate::mcp::base64_carries_credential(text, credential),
        Value::Array(items) => items
            .iter()
            .any(|item| carries_credential(item, credential)),
        Value::Object(entries) => entries.iter().any(|(key, entry)| {
            crate::mcp::base64_carries_credential(key, credential)
                || carries_credential(entry, credential)
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// The secrets one run's recorded results must not carry.
#[derive(Clone, Copy)]
pub(crate) struct Scrubbed<'a> {
    /// The run's short-lived token: replaced wherever it appears, as before.
    pub(crate) token: Option<&'a str>,
    /// The Vault values the run's actions carry: replaced in their plain and
    /// encoded forms.
    pub(crate) values: &'a [String],
}

impl Scrubbed<'_> {
    /// Returns the text with every secret removed, in one pass over the text as
    /// it was: a replacement cannot feed a later match, so a short value
    /// spelled inside the marker never grows the answer.
    pub(crate) fn text(&self, text: &str) -> String {
        self.text_with(text, None)
    }

    /// Returns the text with every secret removed, plus one extra plain secret
    /// the caller names: the MCP server's credential, when the answer carries
    /// one. The credential is replaced plainly only, as it always was.
    pub(super) fn text_with(&self, text: &str, extra: Option<&str>) -> String {
        let mut spans = redaction_spans(text, self.values);
        for secret in [self.token, extra]
            .into_iter()
            .flatten()
            .filter(|secret| !secret.is_empty())
        {
            spans = merge_span_lists(&spans, &form_spans(text, secret));
        }

        replace_spans(text, spans)
    }
}

/// The byte spans of every secret form of every Vault value in one text.
///
/// The selection's forms are deduplicated first, so the same value attached to
/// many entries is searched once, and each match is merged into the result as
/// it is found. Working memory is the merged list, whose length is bounded by
/// the text's own length, not by the number of entries.
///
/// The spans are found in the text as it was, then merged, so a value that
/// contains another value, a value listed twice, or a value spelled inside the
/// marker cannot make the result grow or leave a fragment behind. A longer
/// match absorbs a shorter one it contains, so a padded base64 form is
/// replaced whole and never exposes the rest of a longer value.
pub(crate) fn redaction_spans(text: &str, values: &[String]) -> Vec<(usize, usize)> {
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for form in distinct_forms(values) {
        // One form's matches are ordered, so they merge in one linear pass;
        // the two ordered lists then merge in one linear sweep. Nothing is
        // inserted in the middle, so interleaved forms stay linear.
        merged = merge_span_lists(&merged, &form_spans(text, &form));
    }

    merged
}

/// One form's matches in one text, merged into ordered, disjoint intervals.
///
/// The matches arrive in order, so a match can only extend or follow the last
/// interval: merging them is linear in the text, not quadratic in the matches.
fn form_spans(text: &str, form: &str) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    each_span(text, form, |start, end| {
        push_span(&mut spans, start, end);
    });

    spans
}

/// Merges two ordered, disjoint span lists into one in a single sweep.
fn merge_span_lists(first: &[(usize, usize)], second: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut merged = Vec::with_capacity(first.len() + second.len());
    let mut left = first.iter().copied().peekable();
    let mut right = second.iter().copied().peekable();
    loop {
        let next = match (left.peek(), right.peek()) {
            (Some(left_span), Some(right_span)) if left_span.0 <= right_span.0 => left.next(),
            (Some(_), Some(_)) => right.next(),
            (Some(_), None) => left.next(),
            (None, Some(_)) => right.next(),
            (None, None) => break,
        };
        let (start, end) = next.expect("the merge names one of its sides");
        push_span(&mut merged, start, end);
    }

    merged
}

/// The distinct spellings one selection of Vault values may appear in.
pub(crate) fn distinct_forms(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut forms = Vec::new();
    for value in values {
        for form in value_forms(value) {
            if seen.insert(form.clone()) {
                forms.push(form);
            }
        }
    }

    forms
}

/// Calls `found` for every occurrence of one form in one text, overlapping
/// ones included.
///
/// A form that overlaps its own match must not leave the rest of the secret
/// spelled behind the marker. The search advances one character at a time, so
/// a form starting inside a multi-byte character is never split.
fn each_span(text: &str, form: &str, mut found: impl FnMut(usize, usize)) {
    if form.is_empty() {
        return;
    }
    let mut search = 0;
    while let Some(offset) = text[search..].find(form) {
        let start = search + offset;
        found(start, start + form.len());
        let step = text[start..].chars().next().map_or(1, char::len_utf8);
        search = start + step;
    }
}

/// Appends one span to an ordered, disjoint list, merging it with the last
/// interval when it overlaps, touches, or starts at the same byte.
///
/// The caller passes spans in order, so one comparison with the tail is
/// enough; nothing is inserted in the middle.
fn push_span(spans: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    match spans.last_mut() {
        Some(last) if start <= last.1 => last.1 = last.1.max(end),
        _ => spans.push((start, end)),
    }
}

/// Builds one text with every span replaced by the marker.
fn replace_spans(text: &str, spans: Vec<(usize, usize)>) -> String {
    if spans.is_empty() {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end) in spans {
        output.push_str(&text[cursor..start]);
        output.push_str("[redacted]");
        cursor = end;
    }
    output.push_str(&text[cursor..]);

    output
}

/// The spellings one Vault value may appear in.
///
/// The plain value is always searched. A value long enough to be worth
/// encoding is also searched in the base64 forms (standard and URL-safe,
/// padded and unpadded) and in its percent-encoded form, because an action's
/// output may print bytes a shell or an HTTP request encoded. A short value's
/// encodings are common text, so they are left alone.
fn value_forms(value: &str) -> Vec<String> {
    if value.is_empty() {
        return Vec::new();
    }
    let mut forms = vec![value.to_owned()];
    if value.len() >= neha::vault::MIN_SCRUB_BYTES {
        forms.extend(encoded_forms(value));
    }
    forms.sort_unstable();
    forms.dedup();

    forms
}

/// Returns the encoded forms one Vault value can appear as, without its plain
/// form. The forms are deduplicated: one value can spell the same encoding
/// twice (the two base64 alphabets agree, or padding is absent anyway).
fn encoded_forms(value: &str) -> Vec<String> {
    let mut forms = vec![
        BASE64_STANDARD.encode(value),
        BASE64_STANDARD_NO_PAD.encode(value),
        BASE64_URL_SAFE.encode(value),
        BASE64_URL_SAFE_NO_PAD.encode(value),
        percent_encoded(value),
    ];
    forms.sort_unstable();
    forms.dedup();

    forms
}

/// Returns the percent-encoded form a URL would carry one value in.
pub(crate) fn percent_encoded(value: &str) -> String {
    let unchanged =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
    if value.bytes().all(unchanged) {
        // A value URL encoding leaves untouched is already its plain form.
        return value.to_owned();
    }
    let mut encoded = String::with_capacity(value.len() * 3);
    for byte in value.bytes() {
        if unchanged(byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }

    encoded
}

#[cfg(test)]
impl crate::runs::ActionScrubber for Scrubbed<'_> {
    fn text(&self, text: &str) -> String {
        Scrubbed::text(self, text)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_REASONING_BYTES, REASONING_HEAD_BYTES, REASONING_TAIL_BYTES, reasoning_preview,
        reasoning_row, reasoning_row_with, truncate_reasoning,
    };
    use neha_loop::model::ReasoningCapture;

    #[test]
    fn short_and_exact_limit_reasoning_is_kept_whole() {
        for text in ["short".to_owned(), "a".repeat(MAX_REASONING_BYTES)] {
            let (kept, omitted) = truncate_reasoning(text.clone());
            assert_eq!(kept, text);
            assert_eq!(omitted, 0);
        }
    }

    #[test]
    fn overlong_reasoning_keeps_the_head_and_tail() {
        let text = format!(
            "{}{}{}",
            "h".repeat(REASONING_HEAD_BYTES),
            "m".repeat(100),
            "t".repeat(REASONING_TAIL_BYTES)
        );
        let (kept, omitted) = truncate_reasoning(text);
        assert_eq!(kept.len(), MAX_REASONING_BYTES);
        assert_eq!(omitted, 100);
        assert!(kept.starts_with(&"h".repeat(REASONING_HEAD_BYTES)));
        assert!(kept.ends_with(&"t".repeat(REASONING_TAIL_BYTES)));
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        let text = "é界".repeat(16_000);
        let (kept, omitted) = truncate_reasoning(text.clone());
        assert_eq!(text.len(), 80_000);
        assert_eq!(kept.len(), 65_532);
        assert_eq!(omitted, 14_468);
        assert_eq!(kept.chars().count(), 26_213);
        assert!(kept.starts_with('é'));
        assert!(kept.ends_with('界'));
    }

    #[test]
    fn a_reasoning_row_previews_the_first_nonempty_paragraph() {
        let row = reasoning_row(ReasoningCapture {
            text: Some(format!(
                "\n\t\n  first   line\nsecond\tline\n\n{}",
                "x".repeat(200)
            )),
            redacted: false,
        });
        assert_eq!(row.preview, "first line second line");
        assert!(!row.preview.contains('\n'));
        assert!(!row.redacted, "Vault replacement is not Provider redaction");
        assert_eq!(row.text_bytes, row.text.as_ref().unwrap().len() as u64);
        let long = reasoning_row(ReasoningCapture {
            text: Some("x".repeat(200)),
            redacted: false,
        });
        assert_eq!(long.preview.chars().count(), 160);
        assert_eq!(
            reasoning_preview(" \n\t\n only   words \n next \n\nlater"),
            "only words next"
        );
        assert_eq!(reasoning_preview("a\u{1b}b\nc"), "a b c");
    }

    #[test]
    fn a_hidden_capture_has_no_text_or_preview() {
        let row = reasoning_row(ReasoningCapture {
            text: None,
            redacted: true,
        });
        assert_eq!(row.text, None);
        assert!(row.preview.is_empty());
        assert_eq!(row.text_bytes, 0);
        assert_eq!(row.omitted_bytes, 0);
        assert!(row.redacted);
    }

    #[test]
    fn a_reasoning_row_normalizes_nul_before_counting_bytes() {
        let row = reasoning_row(ReasoningCapture {
            text: Some("before\0after".to_owned()),
            redacted: false,
        });
        assert_eq!(row.text.as_deref(), Some("before after"));
        assert_eq!(row.preview, "before after");
        assert_eq!(row.text_bytes, 12);
        assert_eq!(row.omitted_bytes, 0);
    }

    #[test]
    fn final_redaction_rejects_a_secret_assembled_at_the_truncation_seam() {
        let secret = "seam-secret";
        // The middle is omitted, so the kept head and tail spell the secret
        // only after truncation joins them.
        let text = format!(
            "{}{}{}{}{}",
            "h".repeat(REASONING_HEAD_BYTES - 5),
            &secret[..5],
            "m".repeat(100),
            &secret[5..],
            "t".repeat(REASONING_TAIL_BYTES - (secret.len() - 5)),
        );
        let values = vec![secret.to_owned()];
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some(text),
                redacted: false,
            },
            super::Scrubbed {
                token: None,
                values: &values,
            },
        );
        assert_eq!(row.text, None);
        assert!(row.preview.is_empty());
        assert_eq!(row.text_bytes, 0);
        assert_eq!(row.omitted_bytes, 0);
        assert!(!row.redacted, "Vault withholding is not Provider redaction");
    }

    #[test]
    fn final_redaction_rejects_a_secret_assembled_by_preview_folding() {
        let secret = "folded secret";
        let values = vec![secret.to_owned()];
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some("folded\tsecret".to_owned()),
                redacted: true,
            },
            super::Scrubbed {
                token: None,
                values: &values,
            },
        );
        assert_eq!(row.text, None);
        assert!(row.preview.is_empty());
        assert!(
            row.redacted,
            "the Provider's flag survives Vault withholding"
        );
    }

    #[test]
    fn truncation_counts_only_the_bytes_left_after_redaction() {
        let secret = "sk-a-secret-value";
        let text = format!(
            "{}{}{}",
            "a".repeat(MAX_REASONING_BYTES),
            secret,
            "z".repeat(MAX_REASONING_BYTES)
        );
        let values = vec![secret.to_owned()];
        let redacted = super::Scrubbed {
            token: None,
            values: &values,
        }
        .text(&text);
        let expected_omitted = redacted.len() - MAX_REASONING_BYTES;
        let row = reasoning_row(ReasoningCapture {
            text: Some(redacted),
            redacted: false,
        });
        assert_eq!(row.text.as_ref().unwrap().len(), MAX_REASONING_BYTES);
        assert_eq!(row.omitted_bytes, expected_omitted as u64);
        assert!(!row.text.unwrap().contains(secret));
        assert!(!row.redacted);
    }
}
