//! One coding-conversation turn's shared scrubbing and size budget.
//!
//! The exit capture and the client read reduce a Computer's parsed turn through
//! the same rules here: every human-readable field is scrubbed, the transient
//! running word never enters a stored snapshot, and the serialized snapshot is
//! kept within [`MAX_CONVERSATION_SNAPSHOT_BYTES`].

use neha::coding_conversation::{CodingConversationTurn, is_safe_session_id};
use neha::coding_transcript::fit_conversation_turn;

use crate::run::redaction::Scrubbed;

/// The most bytes one stored conversation snapshot may occupy.
pub const MAX_CONVERSATION_SNAPSHOT_BYTES: usize = 16 * 1024;

/// Returns the turn with every human-readable field passed through `scrubber`.
///
/// The agent's session id is scrubbed too and must still be a safe identifier
/// afterwards: a value the scrubber rewrote can no longer be copied into a
/// shell, so it is dropped instead of being kept with a redaction marker.
pub fn scrub_turn(turn: &CodingConversationTurn, scrubber: &Scrubbed) -> CodingConversationTurn {
    CodingConversationTurn {
        agent_session_id: turn
            .agent_session_id
            .as_deref()
            .map(|session_id| scrubber.text(session_id))
            .filter(|session_id| is_safe_session_id(session_id)),
        prompt: turn.prompt.as_deref().map(|prompt| scrubber.text(prompt)),
        prompt_source: turn
            .prompt_source
            .as_deref()
            .map(|source| scrubber.text(source)),
        replies: turn
            .replies
            .iter()
            .map(|reply| scrubber.text(reply))
            .collect(),
        reply_times: turn.reply_times.clone(),
        live_replies_unavailable: turn.live_replies_unavailable,
        status: turn.status,
        error: turn.error.as_deref().map(|error| scrubber.text(error)),
        truncated: turn.truncated,
        no_turn_recorded: turn.no_turn_recorded,
        backfill_attempted: turn.backfill_attempted,
        stream_structured: turn.stream_structured,
        stream_unstructured: turn.stream_unstructured,
    }
}

/// Clears transient live-only fields so persisted or exited turns never carry them.
pub fn clear_transient_live_fields(turn: &mut CodingConversationTurn) {
    turn.live_replies_unavailable = false;
}

/// Serializes one turn as a bounded snapshot, or `None` when it cannot fit.
///
/// The transient running word is always cleared: a snapshot is only written
/// for a turn that already ended. The caller stores `None` as "no snapshot"
/// rather than writing an oversized or transient value.
pub fn snapshot_json(turn: &CodingConversationTurn) -> Option<String> {
    let mut turn = turn.clone();
    clear_transient_live_fields(&mut turn);
    let turn = fit_turn(turn);
    let json = serde_json::to_string(&turn).ok()?;
    (json.len() <= MAX_CONVERSATION_SNAPSHOT_BYTES).then_some(json)
}

/// Parses one stored snapshot and clears any transient word it carries.
///
/// A snapshot that does not parse is treated as absent by the caller. The
/// stored fields are scrubbed again with the current keys before they answer.
pub fn decode_snapshot(json: &str) -> Option<CodingConversationTurn> {
    let mut turn: CodingConversationTurn = serde_json::from_str(json).ok()?;
    clear_transient_live_fields(&mut turn);
    Some(turn)
}

/// Shrinks one turn until its serialized JSON fits the snapshot budget.
///
/// The earliest reply paragraphs go first, so a long conversation keeps its
/// latest answer; when only the newest paragraph remains it is trimmed from
/// the tail. A prompt or failure reason still over the budget is trimmed the
/// same way, and a session id is dropped entirely rather than shortened. Every
/// change sets `truncated`.
pub fn fit_turn(mut turn: CodingConversationTurn) -> CodingConversationTurn {
    fit_conversation_turn(std::mem::take(&mut turn), MAX_CONVERSATION_SNAPSHOT_BYTES)
}

/// Returns the byte length of one turn's JSON serialization.
#[cfg(test)]
fn serialized_len(turn: &CodingConversationTurn) -> usize {
    serde_json::to_string(turn).map_or(usize::MAX, |json| json.len())
}

#[cfg(test)]
mod tests {
    use neha::coding_conversation::CodingTurnStatus;

    use crate::run::redaction::Scrubbed;

    use super::*;

    /// Builds a turn with one large reply paragraph for budget tests.
    fn turn_with_replies(replies: &[&str]) -> CodingConversationTurn {
        CodingConversationTurn {
            prompt: Some("do the thing".to_owned()),
            replies: replies.iter().map(|reply| (*reply).to_owned()).collect(),
            status: CodingTurnStatus::Completed,
            ..CodingConversationTurn::default()
        }
    }

    #[test]
    fn fitting_keeps_the_newest_replies_under_the_budget() {
        // Two large paragraphs plus the oldest one exceed the 16 KiB budget,
        // so the oldest paragraph has to go while the newest survives.
        let large = "x".repeat(9 * 1024);
        let larger = "z".repeat(9 * 1024);
        let turn = turn_with_replies(&["oldest", &large, &larger, "newest"]);
        let fitted = fit_turn(turn);
        assert!(fitted.truncated);
        assert!(serialized_len(&fitted) <= MAX_CONVERSATION_SNAPSHOT_BYTES);
        assert_eq!(fitted.replies.last().map(String::as_str), Some("newest"));
        assert!(!fitted.replies.iter().any(|reply| reply == "oldest"));
        assert!(
            fitted.replies.iter().any(|reply| reply == &larger),
            "the latest large paragraph survives while the earliest ones are dropped"
        );
    }

    #[test]
    fn fitting_trims_the_last_reply_tail_when_it_alone_is_too_large() {
        let huge = "y".repeat(40 * 1024);
        let fitted = fit_turn(turn_with_replies(&[&huge]));
        assert!(fitted.truncated);
        assert!(serialized_len(&fitted) <= MAX_CONVERSATION_SNAPSHOT_BYTES);
        assert_eq!(fitted.replies.len(), 1);
        assert!(fitted.replies[0].len() < huge.len());
        assert!(huge.starts_with(&fitted.replies[0]));
    }

    #[test]
    fn fitting_keeps_multibyte_prefixes_on_character_boundaries() {
        let huge = "é".repeat(20 * 1024);
        let fitted = fit_turn(turn_with_replies(&[&huge]));
        assert!(serialized_len(&fitted) <= MAX_CONVERSATION_SNAPSHOT_BYTES);
        assert!(fitted.replies[0].chars().all(|character| character == 'é'));
    }

    #[test]
    fn snapshot_json_never_carries_transient_or_legacy_live_fields() {
        let at: neha::time::Timestamp = "2026-01-01T00:00:00Z".parse().expect("a timestamp");
        let mut turn = turn_with_replies(&["done"]);
        turn.reply_times = vec![Some(at)];
        turn.live_replies_unavailable = true;
        turn.prompt_source = Some("handoff.md".to_owned());
        let json = snapshot_json(&turn).expect("a small turn fits");
        for field in [
            "live_replies_unavailable",
            "live_status",
            "activity_count",
            "unstructured_output",
            "last_activity_at",
        ] {
            assert!(
                !json.contains(field),
                "{field} must stay out of the snapshot"
            );
        }
        assert!(json.contains("handoff.md"));
        let decoded = decode_snapshot(&json).expect("the snapshot parses");
        assert!(!decoded.live_replies_unavailable);
        assert_eq!(decoded.reply_times, vec![Some(at)]);
        assert_eq!(decoded.prompt_source.as_deref(), Some("handoff.md"));

        let transient = serde_json::to_string(&turn).expect("turn serializes");
        let decoded = decode_snapshot(&transient).expect("the snapshot parses");
        assert!(!decoded.live_replies_unavailable);
    }

    #[test]
    fn fitting_keeps_reply_times_aligned_with_the_remaining_replies() {
        let at = |text: &str| -> neha::time::Timestamp { text.parse().expect("a timestamp") };
        let large = "x".repeat(9 * 1024);
        let larger = "z".repeat(9 * 1024);
        let mut turn = turn_with_replies(&["oldest", &large, &larger, "newest"]);
        turn.reply_times = vec![
            Some(at("2026-01-01T00:00:01Z")),
            Some(at("2026-01-01T00:00:02Z")),
            Some(at("2026-01-01T00:00:03Z")),
            Some(at("2026-01-01T00:00:04Z")),
        ];
        let fitted = fit_turn(turn);
        assert_eq!(fitted.replies.len(), fitted.reply_times.len());
        assert_eq!(fitted.replies.last().map(String::as_str), Some("newest"));
        assert_eq!(
            fitted.reply_times.last().copied().flatten(),
            Some(at("2026-01-01T00:00:04Z"))
        );

        let huge = "y".repeat(40 * 1024);
        let mut single = turn_with_replies(&[&huge]);
        single.reply_times = vec![Some(at("2026-01-01T00:00:05Z"))];
        let fitted = fit_turn(single);
        assert_eq!(fitted.replies.len(), 1);
        assert_eq!(fitted.reply_times, vec![Some(at("2026-01-01T00:00:05Z"))]);
    }

    #[test]
    fn scrubbing_preserves_reply_times() {
        let at: neha::time::Timestamp = "2026-01-01T00:00:00Z".parse().expect("a timestamp");
        let mut turn = turn_with_replies(&["uses secret-value"]);
        turn.reply_times = vec![Some(at)];
        let scrubber = Scrubbed::new(None, &["secret-value".to_owned()]);
        let scrubbed = scrub_turn(&turn, &scrubber);
        assert_eq!(scrubbed.replies, vec!["uses [redacted]".to_owned()]);
        assert_eq!(scrubbed.reply_times, vec![Some(at)]);
    }

    #[test]
    fn fitting_clears_mismatched_reply_times_even_under_budget() {
        let at: neha::time::Timestamp = "2026-01-01T00:00:00Z".parse().expect("a timestamp");
        let mut turn = turn_with_replies(&["one", "two"]);
        turn.reply_times = vec![Some(at)];
        let fitted = fit_turn(turn);
        assert!(!fitted.truncated);
        assert_eq!(fitted.replies, vec!["one".to_owned(), "two".to_owned()]);
        assert!(fitted.reply_times.is_empty());
    }

    #[test]
    fn fitting_folds_all_unknown_reply_times_to_empty() {
        let large = "x".repeat(9 * 1024);
        let larger = "z".repeat(9 * 1024);
        let mut turn = turn_with_replies(&["oldest", &large, &larger, "newest"]);
        turn.reply_times = vec![None, None, None, None];
        let fitted = fit_turn(turn);
        assert_eq!(fitted.replies.last().map(String::as_str), Some("newest"));
        assert!(fitted.reply_times.is_empty());
    }

    #[test]
    fn fitting_folds_all_unknown_reply_times_even_under_budget() {
        let mut turn = turn_with_replies(&["one", "two"]);
        turn.reply_times = vec![None, None];
        let fitted = fit_turn(turn);
        assert!(!fitted.truncated);
        assert_eq!(fitted.replies, vec!["one".to_owned(), "two".to_owned()]);
        assert!(fitted.reply_times.is_empty());
    }

    #[test]
    fn fitting_drops_all_unknown_reply_times_before_deciding_to_truncate() {
        let mut reply = "x".repeat(14_000);
        let mut turn = turn_with_replies(&[reply.as_str()]);
        loop {
            turn.replies[0] = reply.clone();
            let mut with_nulls = turn.clone();
            with_nulls.reply_times = vec![None];
            let with_nulls_len = serde_json::to_string(&with_nulls).unwrap().len();
            let without_nulls_len = serialized_len(&turn);
            if with_nulls_len > MAX_CONVERSATION_SNAPSHOT_BYTES
                && without_nulls_len <= MAX_CONVERSATION_SNAPSHOT_BYTES
            {
                break;
            }
            reply.push('x');
        }
        turn.reply_times = vec![None];
        let fitted = fit_turn(turn);
        assert!(!fitted.truncated);
        assert_eq!(fitted.replies, vec![reply]);
        assert!(fitted.reply_times.is_empty());
    }
}
