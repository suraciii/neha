//! Run-side redaction adapters over [`crate::vault::SecretSet`].
//!
//! Reasoning capture normalization/truncation, Computer action result scrubbing,
//! and app Card construction live here, while the authoritative secret matching
//! and scrubbing rules live in [`crate::vault::SecretSet`].

use neha::id::Id;
use neha::record::{APP_CARD_KIND, CardData};
use neha_computer::{ActionResult, ActionStatus, ToolOutput};
use neha_loop::model::ReasoningCapture;
use serde_json::Value;

use crate::commands::{VAULT_WITHHELD_FAILURE, VAULT_WITHHELD_SUCCESS};
use crate::store::{MAX_REASONING_BYTES, MAX_REASONING_PREVIEW_CHARS, ReasoningRow};
use crate::vault::SecretSet;

/// The beginning of an overlong reasoning text that is kept.
const REASONING_HEAD_BYTES: usize = 16 * 1024;
/// The end of an overlong reasoning text that is kept.
const REASONING_TAIL_BYTES: usize = 48 * 1024;

/// A compiled set of secrets that one Run's recorded results must not carry.
///
/// Thin Run-side adapter over [`SecretSet`]: compiles the run token and Vault
/// values once and implements [`crate::bot::run::ActionScrubber`] for recovered
/// actions.
pub(crate) struct Scrubbed {
    secrets: SecretSet,
}

impl Scrubbed {
    /// Returns an empty scrubber that matches nothing.
    pub(crate) fn empty() -> Self {
        Self {
            secrets: SecretSet::empty(),
        }
    }

    /// Compiles one scrubber for the run token and Vault values in scope.
    ///
    /// Both the run token (`NEHA_BOT_TOKEN`) and every Vault value receive
    /// full treatment through [`SecretSet`].
    pub(crate) fn new(token: Option<&str>, values: &[String]) -> Self {
        Self {
            secrets: crate::vault::run_scope(token, values),
        }
    }

    /// Returns the underlying compiled [`SecretSet`].
    pub(crate) fn as_secret_set(&self) -> &SecretSet {
        &self.secrets
    }

    /// Returns `text` with every secret removed in one pass.
    pub(crate) fn text(&self, text: &str) -> String {
        self.secrets.scrub_text(text)
    }
}

impl crate::bot::run::ActionScrubber for Scrubbed {
    fn text(&self, text: &str) -> String {
        self.secrets.scrub_text(text)
    }
}

impl crate::bot::process_sessions::PrefixScrubber for Scrubbed {
    fn partial_suffix_len(&self, raw: &str) -> usize {
        // The set knows every form it matches, encoded ones included, so the
        // answer is the same judgement its scrubbing makes.
        self.secrets.partial_suffix_len(raw)
    }

    fn scrub_prefix(&self, raw: &str, limit: usize, budget: usize) -> (String, usize) {
        // Every match is replaced with the same marker `scrub_text` writes, so
        // a window and a whole-result scrub agree on the final text. The
        // budget counts the scrubbed text: a whole match is answered as its
        // short marker even when the match itself is much longer.
        let limit = limit.min(raw.len());
        let mut text = String::new();
        let mut cursor = 0;
        for (start, end) in self.secrets.match_spans(raw) {
            if start >= limit {
                break;
            }
            if end > limit {
                // This match crosses the safe end: the withheld tail may still
                // complete it, so it waits for a later read.
                break;
            }
            if start > cursor {
                let plain = &raw[cursor..start];
                let room = budget.saturating_sub(text.len());
                if room == 0 {
                    return (text, cursor);
                }
                if plain.len() <= room {
                    text.push_str(plain);
                } else {
                    let take = crate::bot::process_sessions::floor_char_boundary(plain, room);
                    text.push_str(&plain[..take]);
                    return (text, cursor + take);
                }
                cursor = start;
            }
            let room = budget.saturating_sub(text.len());
            if room < crate::vault::REDACTED.len() {
                if cursor == 0 && text.is_empty() {
                    // The other stream spent the shared budget down to less
                    // than one marker. A marker is short and is not the
                    // secret: answering it over the cut moves this stream's
                    // cursor instead of stalling it on every read.
                    text.push_str(crate::vault::REDACTED);
                    return (text, end);
                }
                // The bytes before the match were answered; the match waits
                // for the next read.
                return (text, cursor);
            }
            text.push_str(crate::vault::REDACTED);
            cursor = end;
        }
        let room = budget.saturating_sub(text.len());
        if room == 0 {
            return (text, cursor);
        }
        let tail = &raw[cursor..limit];
        let take = crate::bot::process_sessions::floor_char_boundary(tail, tail.len().min(room));
        text.push_str(&tail[..take]);
        (text, cursor + take)
    }
}

/// Builds the bounded row stored for one normalized Provider capture.
///
/// This entry point is for text that has already been redacted. A Run uses
/// [`reasoning_row_with`] so the final stored text and preview are checked too.
pub(crate) fn reasoning_row(capture: ReasoningCapture) -> ReasoningRow {
    reasoning_row_with(capture, &Scrubbed::empty())
}

/// Builds the bounded row stored for one Provider capture and its scrubber.
///
/// NUL is replaced before any length is counted. Redaction runs before
/// truncation and again on both final strings: joining the head and tail, or
/// folding preview whitespace, can otherwise assemble a secret that was split
/// in the Provider's text. A capture that still carries an unredacted secret
/// on that final pass is withheld whole rather than risking a larger
/// replacement or a partial erase.
pub(crate) fn reasoning_row_with(capture: ReasoningCapture, scrubbed: &Scrubbed) -> ReasoningRow {
    let ReasoningCapture { text, redacted } = capture;
    let Some(text) = text else {
        return hidden_reasoning_row(redacted);
    };
    let text = normalize_reasoning_text(&scrubbed.text(&text));
    let (text, omitted_bytes) = truncate_reasoning(text);
    let preview = reasoning_preview(&text);
    if scrubbed.as_secret_set().contains_unredacted_in_text(&text)
        || scrubbed
            .as_secret_set()
            .contains_unredacted_in_text(&preview)
    {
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

/// Replaces one run's token and Vault values in a Computer action's result.
///
/// It uses the same [`SecretSet::scrub_text`] rule every recorded path uses,
/// so a test that wraps a runtime without a Space holds the run's own
/// implementation.
pub(crate) fn redacted_result(
    mut result: neha_computer::ActionResult,
    scrubbed: &Scrubbed,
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
pub(crate) fn withheld_vault_result(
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

/// Serializes one JSON value with every decoded string, key, and scalar
/// redacted through `secrets`.
#[cfg(test)]
pub(crate) fn serialized_redacted(value: &Value, secrets: &SecretSet) -> String {
    serde_json::to_string(&secrets.scrub_json(value.clone())).unwrap_or_default()
}

/// Builds the app Card one accepted answer shows.
///
/// Every string, key, and scalar the record keeps goes through `secrets`:
/// the tool's arguments, the answer's raw result, and the policy. The Card
/// names the server that made it, so a client can relay the app's calls, and
/// the permissions the server's resource declared, which the Space already
/// limited to the ones it understands.
pub(crate) fn scrubbed_app_card(
    arguments: &Value,
    raw: &Value,
    csp: &str,
    secrets: &SecretSet,
    server: Id,
    permissions: &[String],
) -> CardData {
    let input = secrets.scrub_json(arguments.clone());
    let result = secrets.scrub_json(raw.clone());
    CardData {
        kind: APP_CARD_KIND.to_owned(),
        file: Some(Id::new()),
        input: matches!(input, Value::Object(_) | Value::Array(_) | Value::Null).then_some(input),
        result: Some(result),
        csp: Some(secrets.scrub_text(csp)),
        server: Some(server),
        permissions: (!permissions.is_empty()).then(|| permissions.to_vec()),
        question: None,
        task: None,
    }
}

/// Whether one MCP content block hides a Vault value or the run token.
#[cfg(test)]
pub(crate) fn content_carries_vault(content: &crate::mcp::McpContent, secrets: &SecretSet) -> bool {
    content.carries_credential(secrets)
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_REASONING_BYTES, REASONING_HEAD_BYTES, REASONING_TAIL_BYTES, Scrubbed,
        reasoning_preview, reasoning_row, reasoning_row_with, truncate_reasoning,
    };
    use neha::id::Id;
    use neha_computer::{ProcessChunk, ProcessReply};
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
        let scrubbed = Scrubbed::new(None, &values);
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some(text),
                redacted: false,
            },
            &scrubbed,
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
        let scrubbed = Scrubbed::new(None, &values);
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some("folded\tsecret".to_owned()),
                redacted: true,
            },
            &scrubbed,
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
        let redacted = Scrubbed::new(None, &values).text(&text);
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

    #[test]
    fn short_secrets_do_not_withhold_ordinary_reasoning_prose() {
        // `"helloworld"` base64-decodes to bytes containing `'+'`, and `"type"`
        // decodes to bytes containing `'*'`; neither may withhold prose.
        let punct = vec!["+".to_owned(), "*".to_owned()];
        let scrubbed_punct = Scrubbed::new(None, &punct);
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some("hello world".to_owned()),
                redacted: false,
            },
            &scrubbed_punct,
        );
        assert_eq!(row.text.as_deref(), Some("hello world"));
        assert_eq!(row.preview, "hello world");

        // A 1-byte letter secret `"r"` scrubs literally without withholding
        // via base64 false positives on the surrounding words.
        let letter = vec!["r".to_owned(), "+".to_owned(), "*".to_owned()];
        let scrubbed_letter = Scrubbed::new(None, &letter);
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some("object boolean type".to_owned()),
                redacted: false,
            },
            &scrubbed_letter,
        );
        assert_eq!(row.text.as_deref(), Some("object boolean type"));
    }

    /// Builds one Computer answer for one stream cursor and its text.
    fn reply(cursor: u64, next_cursor: u64, text: &str, exited: bool) -> ProcessReply {
        reply_at(cursor, next_cursor, text, exited, exited, 0)
    }

    /// Builds one Computer answer naming its stream's end and lost bytes.
    fn reply_at(
        cursor: u64,
        next_cursor: u64,
        text: &str,
        exited: bool,
        at_end: bool,
        lost_bytes: u64,
    ) -> ProcessReply {
        ProcessReply {
            session: "process-1".to_owned(),
            stdout: ProcessChunk {
                cursor,
                next_cursor,
                text: text.to_owned(),
                lost_bytes,
                at_end,
            },
            stderr: ProcessChunk::default(),
            exited,
            exit_code: None,
            signal: None,
            pty: false,
            written: 0,
            note: None,
        }
    }

    #[test]
    fn a_split_secret_across_two_reads_is_scrubbed() {
        let secret = "supersecretvalue";
        let scrubber = Scrubbed::new(None, &[secret.to_owned()]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // The first read ends inside the secret: only the suffix that could
        // still become the secret is withheld, and the rest is answered now.
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply(0, 8, "hello su", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(
            first.stdout.text, "hello ",
            "a prompt before the secret is answered at once"
        );
        // The second read completes the secret, so it is answered whole.
        let second = sessions
            .windowed(
                computer,
                Some((6, 0)),
                reply(8, 22, "persecretvalue", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "[redacted]");
        // The exit flushes what is left: nothing.
        let third = sessions
            .windowed(computer, None, reply(22, 22, "", true), &scrubber)
            .expect("the window answers");
        let answered = format!(
            "{}{}{}",
            first.stdout.text, second.stdout.text, third.stdout.text
        );
        for half in ["supersecret", "secretvalue", secret] {
            assert!(
                !answered.contains(half),
                "no read answers half a secret: {answered:?}"
            );
        }
        assert_eq!(answered, "hello [redacted]");
    }

    #[test]
    fn a_short_output_is_answered_at_once() {
        // A dev server that prints one short line and keeps running must not
        // wait for more output: only a tail that could still become a secret
        // is withheld.
        let scrubber = Scrubbed::new(Some("token-value"), &[]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply(0, 6, "ready\n", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "ready\n");
        assert_eq!(first.stdout.next_cursor, 6);
        let second = sessions
            .windowed(
                computer,
                Some((6, 0)),
                reply(6, 25, "Listening on :3000\n", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "Listening on :3000\n");
    }

    #[test]
    fn a_tail_that_could_start_a_secret_is_withheld_until_it_resolves() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // The tail `super` could still grow into the secret: only the part
        // before it is answered.
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply(0, 14, "value is super", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "value is ");
        // The tail resolved into ordinary text, so the rest is answered whole.
        let second = sessions
            .windowed(
                computer,
                Some((9, 0)),
                reply(14, 20, "ficial", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "superficial");

        // The other resolution: the tail completed the secret, so the whole
        // match is answered scrubbed.
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply(0, 14, "value is super", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "value is ");
        let second = sessions
            .windowed(
                computer,
                Some((9, 0)),
                reply(14, 25, "secretvalue", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "[redacted]");
        assert!(
            !format!("{}{}", first.stdout.text, second.stdout.text).contains("supersecretvalue")
        );
    }

    #[test]
    fn a_secret_crossing_the_answer_end_is_held_back() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let (text, covered) = crate::bot::process_sessions::PrefixScrubber::scrub_prefix(
            &scrubber,
            "hello supersecretvalue",
            "hello supersecretvalue".len(),
            8,
        );
        assert_eq!(text, "hello ");
        assert_eq!(covered, 6, "the answer stops before the match's first byte");
    }

    /// A process that ended may still have pages of unread output: only the
    /// Computer's end marker may flush the withheld tail. A secret that spans
    /// the 16 KiB page boundary must not escape in halves across the reads.
    #[test]
    fn a_secret_across_three_ended_pages_never_answers_half_of_it() {
        let secret = "supersecretvalue";
        let scrubber = Scrubbed::new(None, &[secret.to_owned()]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let filler = "a".repeat(16 * 1024 - 8);
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply_at(0, 16 * 1024, &format!("{filler}supersec"), true, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(
            first.stdout.text, filler,
            "the ended process withholds the half a later page completes"
        );
        assert!(!first.stdout.at_end, "unread pages remain");
        let second = sessions
            .windowed(
                computer,
                Some((first.stdout.next_cursor, 0)),
                reply_at(
                    16 * 1024,
                    32 * 1024,
                    &format!("retvalue{}", "b".repeat(16 * 1024 - 8)),
                    true,
                    false,
                    0,
                ),
                &scrubber,
            )
            .expect("the window answers");
        assert!(
            second.stdout.text.starts_with("[redacted]"),
            "the completed secret is scrubbed whole: {:?}",
            second.stdout.text
        );
        let third = sessions
            .windowed(
                computer,
                Some((second.stdout.next_cursor, 0)),
                reply_at(32 * 1024, 32 * 1024 + 4, "tail", true, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert!(third.stdout.at_end);
        let answered = format!(
            "{}{}{}",
            first.stdout.text, second.stdout.text, third.stdout.text
        );
        for half in ["supersec", "retvalue", secret] {
            assert!(
                !answered.contains(half),
                "no read answers half a secret: {half:?} in {answered:?}"
            );
        }
        // The record keeps exactly the answers the Model read, so those never
        // carry a half either.
        for reply in [&first, &second, &third] {
            let recorded = serde_json::to_string(reply).expect("a recorded answer");
            for half in ["supersec", "retvalue", secret] {
                assert!(!recorded.contains(half), "the record carries {half:?}");
            }
        }
    }

    /// A secret that ends the stream while the session still lives is withheld
    /// until more output proves whether it is a secret, then answered once the
    /// stream ends.
    #[test]
    fn a_secret_at_the_stream_end_waits_while_the_session_lives() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // The page ends inside the secret while the process still lives, so
        // the half-completed match is withheld rather than answered.
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply_at(0, 11, "ok supersec", false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "ok ", "the secret's tail is withheld");
        let second = sessions
            .windowed(
                computer,
                Some((first.stdout.next_cursor, 0)),
                reply_at(11, 11, "", false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "", "nothing resolves the tail yet");
        let third = sessions
            .windowed(
                computer,
                Some((second.stdout.next_cursor, 0)),
                reply_at(11, 19, "retvalue", false, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(third.stdout.text, "[redacted]");
        assert!(third.stdout.at_end);
        assert!(
            !format!(
                "{}{}{}",
                first.stdout.text, second.stdout.text, third.stdout.text
            )
            .contains("supersecretvalue")
        );
    }

    /// Bytes the Computer dropped reset the window: the withheld tail cannot
    /// be answered afterwards, and the reset is counted as lost output so the
    /// Model's cursor keeps moving forward.
    #[test]
    fn a_lost_byte_range_resets_the_withheld_window() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply_at(0, 14, "value is super", false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "value is ");
        // The Computer dropped 100 bytes between the tail it withheld and the
        // next text. The withheld "super" cannot be completed, so it is
        // dropped rather than answered as if nothing were missing.
        let second = sessions
            .windowed(
                computer,
                Some((first.stdout.next_cursor, 0)),
                reply_at(14, 118, "xxxx", false, false, 100),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "xxxx");
        assert_eq!(
            second.stdout.lost_bytes, 105,
            "the daemon's gap and the reset tail are both lost"
        );
        assert_eq!(
            second.stdout.next_cursor,
            first.stdout.next_cursor + 105 + 4,
            "the Model's cursor moves past the lost bytes"
        );
        assert!(
            !format!("{}{}", first.stdout.text, second.stdout.text).contains("super"),
            "the reset tail is not answered"
        );
    }

    /// A reply whose stderr cursor is stale must not leave stdout advanced:
    /// the next valid reply continues from the Unix? the same window.
    #[test]
    fn a_rejected_answer_leaves_both_windows_unchanged() {
        let scrubber = Scrubbed::new(None, &[]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let mut first = reply_at(0, 3, "abc", false, false, 0);
        first.stderr = ProcessChunk {
            cursor: 0,
            next_cursor: 3,
            text: "xyz".to_owned(),
            lost_bytes: 0,
            at_end: false,
        };
        let first = sessions
            .windowed(computer, Some((0, 0)), first, &scrubber)
            .expect("the window answers");
        assert_eq!(first.stdout.text, "abc");
        assert_eq!(first.stderr.text, "xyz");
        // stdout is valid but stderr names a byte this Space never answered.
        let mut rejected = reply_at(3, 6, "def", false, false, 0);
        rejected.stderr = ProcessChunk {
            cursor: 99,
            next_cursor: 102,
            text: "bad".to_owned(),
            lost_bytes: 0,
            at_end: false,
        };
        assert!(
            sessions
                .windowed(computer, Some((3, 3)), rejected, &scrubber)
                .is_err(),
            "a stale stderr cursor rejects the whole answer"
        );
        // The valid continuation still starts where the last answer left the
        // Computer, because the rejected answer committed nothing.
        let mut second = reply_at(3, 6, "def", false, false, 0);
        second.stderr = ProcessChunk {
            cursor: 3,
            next_cursor: 6,
            text: "uvw".to_owned(),
            lost_bytes: 0,
            at_end: false,
        };
        let second = sessions
            .windowed(computer, Some((3, 3)), second, &scrubber)
            .expect("the valid answer continues from the unchanged window");
        assert_eq!(second.stdout.text, "def");
        assert_eq!(second.stderr.text, "uvw");
    }

    /// One read answers at most the Computer's increment; the rest of a
    /// larger accumulated window waits for the next read.
    #[test]
    fn one_read_answers_no_more_than_its_increment() {
        let scrubber = Scrubbed::new(None, &[]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let text = "a".repeat(20_000);
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply_at(0, 20_000, &text, false, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(
            first.stdout.text.len(),
            neha_computer::local::MAX_PROCESS_READ_BYTES,
            "the answer is bounded by one increment"
        );
        assert!(
            !first.stdout.at_end,
            "the Space still holds the rest, so the Computer's end is not the answer's"
        );
        let second = sessions
            .windowed(
                computer,
                Some((first.stdout.next_cursor, 0)),
                reply_at(20_000, 20_000, "", false, true, 0),
                &scrubber,
            )
            .expect("the window answers the rest");
        assert_eq!(
            second.stdout.text.len(),
            20_000 - neha_computer::local::MAX_PROCESS_READ_BYTES,
            "the rest waits for the next read"
        );
        assert_eq!(second.stdout.next_cursor, 20_000);
        assert!(
            second.stdout.at_end,
            "the answer reaches the Space's retained end"
        );
    }

    /// A 20 KiB secret that starts at the window's first byte is answered as
    /// its short marker in one read: the budget counts the scrubbed text, so a
    /// long match can never leave `covered` at zero and stall the cursor.
    #[test]
    fn a_long_secret_at_the_window_start_advances() {
        let secret = format!("{}\n{}", "k".repeat(10_000), "v".repeat(10_000));
        // A 20 KiB pattern with every encoded form takes the production set's
        // builder about a minute, which is a pre-existing cost of very long
        // Vault values and not this windowing test's subject. A plain-only
        // pattern matches the same bytes and builds at once.
        let mut builder = neha_mcp::redact::SecretSetBuilder::new();
        builder.add_plain_only(&secret);
        let scrubber = Scrubbed {
            secrets: builder.build(),
        };
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                Some((0, 0)),
                reply_at(0, secret.len() as u64, &secret, false, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "[redacted]");
        assert_eq!(
            first.stdout.next_cursor,
            secret.len() as u64,
            "the whole match is consumed by its marker"
        );
        assert!(first.stdout.at_end, "nothing is left in the window");
        let second = sessions
            .windowed(
                computer,
                Some((first.stdout.next_cursor, 0)),
                reply_at(secret.len() as u64, secret.len() as u64, "", false, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "");
        assert!(second.stdout.at_end);
    }

    /// Replacing many short secrets must not grow the answer past its budget:
    /// the limit applies to the scrubbed text, not to the raw bytes consumed.
    #[test]
    fn short_secret_replacements_never_exceed_the_budget() {
        let scrubber = Scrubbed::new(None, &["secret".to_owned()]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // A separator keeps the matches distinct so each one gets its marker.
        let raw = format!("{}secret", "secrety".repeat(3_999));
        let expected_text = format!("{}[redacted]", "[redacted]y".repeat(3_999));
        let mut reply = reply_at(0, raw.len() as u64, &raw, false, true, 0);
        let mut expected = 0;
        let mut answered = String::new();
        let mut reads = 0;
        loop {
            reads += 1;
            assert!(reads < 20, "the reads reach the end");
            let window = sessions
                .windowed(computer, Some((expected, 0)), reply, &scrubber)
                .expect("the window answers");
            assert!(
                window.stdout.text.len() <= neha_computer::local::MAX_PROCESS_READ_BYTES,
                "one answer stays within the budget: {}",
                window.stdout.text.len()
            );
            assert!(
                window.stdout.next_cursor > expected,
                "the read advances the cursor"
            );
            expected = window.stdout.next_cursor;
            answered.push_str(&window.stdout.text);
            if window.stdout.at_end {
                break;
            }
            reply = reply_at(raw.len() as u64, raw.len() as u64, "", false, true, 0);
        }
        assert_eq!(answered, expected_text, "every match is answered once");
    }

    /// A shared budget can leave the second stream less room than one marker.
    /// The marker still moves that stream's cursor; the answer never stalls at
    /// the same byte.
    #[test]
    fn a_marker_over_the_shared_budget_still_advances_the_other_stream() {
        let scrubber = Scrubbed::new(None, &["secret".to_owned()]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let mut reply = reply_at(0, 16_380, &"a".repeat(16_384), false, true, 0);
        reply.stderr = reply_at(0, 6, "secret", false, true, 0).stdout;
        let window = sessions
            .windowed(computer, Some((0, 0)), reply, &scrubber)
            .expect("the window answers");
        assert_eq!(window.stderr.text, "[redacted]");
        assert_eq!(
            window.stderr.next_cursor, 6,
            "the stderr match is consumed even when the shared budget ran out"
        );
    }

    /// The two streams withhold and answer independently: a held stdout tail
    /// never blocks stderr, and a secret in stderr stays hidden.
    #[test]
    fn the_two_streams_withhold_and_answer_independently() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = crate::bot::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let mut first = reply_at(0, 14, "value is super", false, false, 0);
        first.stderr = ProcessChunk {
            cursor: 0,
            next_cursor: 5,
            text: "okay\n".to_owned(),
            lost_bytes: 0,
            at_end: false,
        };
        let first = sessions
            .windowed(computer, Some((0, 0)), first, &scrubber)
            .expect("the window answers");
        assert_eq!(first.stdout.text, "value is ", "the stdout tail waits");
        assert_eq!(
            first.stderr.text, "okay\n",
            "stderr is answered while stdout withholds"
        );
        let mut second = reply_at(14, 20, "ficial", false, false, 0);
        second.stderr = ProcessChunk {
            cursor: 5,
            next_cursor: 5,
            text: String::new(),
            lost_bytes: 0,
            at_end: false,
        };
        let second = sessions
            .windowed(
                computer,
                Some((first.stdout.next_cursor, 5)),
                second,
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "superficial");
        assert_eq!(second.stderr.text, "");
    }
}
