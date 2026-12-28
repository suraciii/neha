//! The sentinel a Bot writes to stay silent, and how one final reply is read.
//!
//! An unaddressed Group Message that admits a silent answer lets its Bot end
//! without a Message. A Model rarely answers with no tokens at all, so the
//! Space reads a small set of placeholder replies as silence. The reading
//! lives here, once, so a live completion and a recovered one agree.

/// The sentinel a Model writes when it has nothing to add.
pub const NO_REPLY: &str = "NO_REPLY";

/// What one final reply means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinalReply {
    /// Nothing to post: an empty reply, only the sentinel, or placeholder
    /// punctuation.
    Silent,
    /// Real prose, with stray sentinels removed from its edges.
    Prose(String),
    /// Only the sentinel, on a Run that must answer: never posted as a
    /// User-visible Message; the loop nudges once and treats a persistent
    /// sentinel as an empty-reply failure.
    Sentinel(String),
}

/// Classifies one final reply for a Run that may or may not end silently.
///
/// `may_end_silently` is the Run's permission, not the Model's choice: only a
/// Run admitted with `allow_silent` and with no visible side effect may end
/// without a Message. An edge sentinel beside real prose is always removed;
/// the prose is then posted on every Run.
#[must_use]
pub fn classify_final_reply(text: &str, may_end_silently: bool) -> FinalReply {
    if text.trim().is_empty() {
        return FinalReply::Silent;
    }
    let (body, had_sentinel) = strip_edge_sentinels(text);
    if had_sentinel && body.is_empty() {
        return if may_end_silently {
            FinalReply::Silent
        } else {
            FinalReply::Sentinel(text.to_owned())
        };
    }
    if body
        .chars()
        .all(|character| character.is_whitespace() || matches!(character, '.' | '…'))
    {
        return if may_end_silently {
            FinalReply::Silent
        } else {
            FinalReply::Prose(body.clone())
        };
    }
    FinalReply::Prose(body)
}

/// Removes `NO_REPLY` tokens from the two edges of the reply.
///
/// A token counts only when a text edge or whitespace bounds it, so an
/// identifier such as `NO_REPLY_POLICY`, and prose that mentions the sentinel
/// in its body, keep their words. A reply with no edge sentinel is returned
/// exactly as written, so its own indentation and trailing whitespace survive;
/// a reply a sentinel was removed from keeps its trimmed body. The flag says
/// whether a sentinel was removed.
fn strip_edge_sentinels(text: &str) -> (String, bool) {
    let mut body = text.trim();
    let mut stripped = false;
    loop {
        let mut next = body;
        if let Some(rest) = body.strip_prefix(NO_REPLY)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            next = rest.trim_start();
            stripped = true;
        }
        if let Some(rest) = next.strip_suffix(NO_REPLY)
            && (rest.is_empty() || rest.ends_with(char::is_whitespace))
        {
            next = rest.trim_end();
            stripped = true;
        }
        if next == body {
            // Nothing was removed, so the reply keeps its own edges: a leading
            // indent or trailing newline survives.
            if !stripped {
                return (text.to_owned(), false);
            }
            return (next.to_owned(), stripped);
        }
        if next.is_empty() {
            return (String::new(), stripped);
        }
        body = next;
    }
}

#[cfg(test)]
mod tests {
    use super::{FinalReply, NO_REPLY, classify_final_reply};

    #[test]
    fn an_empty_reply_is_silent_on_every_run() {
        assert_eq!(classify_final_reply("", false), FinalReply::Silent);
        assert_eq!(classify_final_reply("  \n\t", false), FinalReply::Silent);
    }

    #[test]
    fn the_sentinel_is_silent_only_when_the_run_may_end_silently() {
        assert_eq!(classify_final_reply(NO_REPLY, true), FinalReply::Silent);
        assert_eq!(
            classify_final_reply(NO_REPLY, false),
            FinalReply::Sentinel(NO_REPLY.to_owned())
        );
        for repeated in ["NO_REPLY NO_REPLY", "NO_REPLY\n\nNO_REPLY"] {
            assert_eq!(
                classify_final_reply(repeated, true),
                FinalReply::Silent,
                "{repeated}"
            );
            assert_eq!(
                classify_final_reply(repeated, false),
                FinalReply::Sentinel(repeated.to_owned()),
                "{repeated}"
            );
        }
    }

    #[test]
    fn a_reply_without_a_sentinel_keeps_its_own_edges() {
        let indented = "    fn main() {\n        run();\n    }\n";
        assert_eq!(
            classify_final_reply(indented, false),
            FinalReply::Prose(indented.to_owned()),
            "an ordinary reply keeps its indentation"
        );

        // A stripped edge sentinel still trims the body it left behind.
        let sentinel = format!("{NO_REPLY}\n\n    indented body\n");
        assert_eq!(
            classify_final_reply(&sentinel, false),
            FinalReply::Prose("indented body".to_owned())
        );
    }

    #[test]
    fn placeholder_punctuation_is_silent_only_on_an_admitted_run() {
        for placeholder in [".", "...", "…", " . … "] {
            assert_eq!(
                classify_final_reply(placeholder, true),
                FinalReply::Silent,
                "{placeholder}"
            );
            assert_eq!(
                classify_final_reply(placeholder, false),
                FinalReply::Prose(placeholder.to_owned()),
                "{placeholder}"
            );
        }
    }

    #[test]
    fn an_edge_sentinel_is_removed_beside_real_prose() {
        for (text, prose) in [
            ("NO_REPLY\nDone.", "Done."),
            ("Done.\nNO_REPLY", "Done."),
            ("NO_REPLY Done. NO_REPLY", "Done."),
            ("NO_REPLY\n\n你好", "你好"),
            ("NO_REPLY 完成。 NO_REPLY", "完成。"),
        ] {
            assert_eq!(
                classify_final_reply(text, true),
                FinalReply::Prose(prose.to_owned()),
                "{text}"
            );
            assert_eq!(
                classify_final_reply(text, false),
                FinalReply::Prose(prose.to_owned()),
                "an addressed run keeps its prose: {text}"
            );
        }
    }

    #[test]
    fn a_word_that_contains_the_sentinel_is_not_a_sentinel() {
        for text in [
            "NO_REPLY_POLICY is set.",
            "Set NO_REPLY_POLICY on the deployment.",
            "NO_REPLYX",
        ] {
            assert_eq!(
                classify_final_reply(text, true),
                FinalReply::Prose(text.to_owned()),
                "{text}"
            );
        }
        // The sentinel inside a sentence is prose, not an edge token.
        let sentence = "The reply was exactly NO_REPLY in the log.";
        assert_eq!(
            classify_final_reply(sentence, true),
            FinalReply::Prose(sentence.to_owned())
        );
    }

    #[test]
    fn a_sentinel_alone_with_placeholder_punctuation_is_silent_or_prose() {
        assert_eq!(
            classify_final_reply("NO_REPLY ...", true),
            FinalReply::Silent
        );
        assert_eq!(
            classify_final_reply("NO_REPLY ...", false),
            FinalReply::Prose("...".to_owned())
        );
    }
}
