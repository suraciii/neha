//! The sentence splitter: the buffer that decides when a reply's streamed
//! text is complete enough to speak.

/// The shortest first sentence that any punctuation mark may complete.
const MIN_FIRST_CHARS: usize = 8;

/// The shortest later sentence a sentence-ending mark may complete.
const MIN_SENTENCE_CHARS: usize = 32;

/// The shortest later clause a clause break may complete.
const MIN_CLAUSE_CHARS: usize = 60;

/// The longest buffer kept without a punctuation mark.
const MAX_SENTENCE_CHARS: usize = 120;

/// The punctuation marks that end a sentence.
const SENTENCE_ENDERS: [char; 7] = ['。', '！', '？', '.', '!', '?', '…'];

/// The punctuation marks that end a clause.
const CLAUSE_BREAKERS: [char; 7] = ['；', '，', '、', ',', ';', ':', '：'];

/// The marks that belong to the punctuation before them.
const CLOSERS: [char; 10] = ['”', '’', '」', '』', '）', ')', '】', ']', '》', '"'];

/// Returns whether one character ends a sentence.
fn is_breaker(character: char) -> bool {
    SENTENCE_ENDERS.contains(&character) || CLAUSE_BREAKERS.contains(&character)
}

fn is_sentence_ender(character: char) -> bool {
    SENTENCE_ENDERS.contains(&character)
}

/// Returns whether one character closes the punctuation before it.
fn is_closer(character: char) -> bool {
    CLOSERS.contains(&character)
}

/// Cuts a streamed reply into sentences as its text arrives.
///
/// A buffer of at least [`MIN_SENTENCE_CHARS`] characters that meets a
/// punctuation mark, or a line break, completes a sentence once the marks
/// after it are read. A buffer that outgrows [`MAX_SENTENCE_CHARS`] without
/// any is cut at its last blank. Nothing here reads a Provider or keeps
/// more than the unfinished sentence.
#[derive(Debug)]
pub(crate) struct SentenceSplitter {
    buffer: String,
    /// A punctuation mark ended the buffer; the next character decides
    /// whether the sentence is complete.
    pending_break: bool,
    /// An ASCII period ended the buffer; only whitespace or a line end after
    /// it makes it a sentence break, keeping `v3.5` and filenames in one
    /// sentence.
    pending_dot: bool,
    /// The pending break sits at or past the minimum length.
    armed: bool,
    /// The pending break was a line break, which never joins a sentence.
    pending_space: bool,
    /// Whether the next completed sentence is the first of a reply burst.
    first: bool,
}

impl Default for SentenceSplitter {
    fn default() -> Self {
        Self {
            buffer: String::new(),
            pending_break: false,
            pending_dot: false,
            armed: false,
            pending_space: false,
            first: true,
        }
    }
}

impl SentenceSplitter {
    /// An empty splitter.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Feeds one text delta and returns the sentences it completed.
    pub(crate) fn push(&mut self, delta: &str) -> Vec<String> {
        let mut sentences = Vec::new();
        for character in delta.chars() {
            if character == '\r' {
                continue;
            }
            if character == '\n' {
                self.pending_dot = false;
                self.pending_break = true;
                self.pending_space = true;
                self.arm(MIN_SENTENCE_CHARS);
                continue;
            }
            if character == '.' {
                self.buffer.push('.');
                self.pending_dot = true;
                continue;
            }
            if self.pending_dot {
                self.pending_dot = false;
                if character.is_whitespace() {
                    self.pending_break = true;
                    self.arm(MIN_SENTENCE_CHARS);
                } else if is_closer(character) {
                    // A closing quote or bracket after the period belongs to
                    // the sentence; the next non-closer character decides.
                    self.buffer.push(character);
                    self.pending_dot = true;
                    continue;
                }
                // Any other character makes the period part of the token:
                // `v3.5`, `README.md`, `Version.V2`, and `foo.中文` stay
                // together, even when a chunk boundary falls right after the
                // period.
            }
            if is_closer(character) {
                self.buffer.push(character);
                continue;
            }
            if is_breaker(character) {
                self.buffer.push(character);
                self.pending_break = true;
                if is_sentence_ender(character) {
                    self.arm(MIN_SENTENCE_CHARS);
                } else {
                    self.arm(MIN_CLAUSE_CHARS);
                }
                continue;
            }
            if self.pending_break {
                if self.armed {
                    sentences.extend(self.take_sentence());
                } else if self.pending_space {
                    self.buffer.push(' ');
                }
                self.pending_break = false;
                self.armed = false;
                self.pending_space = false;
            }
            self.buffer.push(character);
            if self.buffer.chars().count() > MAX_SENTENCE_CHARS {
                sentences.extend(self.cut());
            }
        }
        sentences
    }

    /// Returns the unfinished sentence, when one is left.
    pub(crate) fn finish(&mut self) -> Option<String> {
        let sentence = self.take_sentence();
        self.first = true;
        sentence
    }

    /// Forgets the unfinished sentence.
    pub(crate) fn reset(&mut self) {
        self.clear();
        self.first = true;
    }

    /// Arms the pending break for the current sentence size.
    fn arm(&mut self, later_threshold: usize) {
        let threshold = if self.first {
            MIN_FIRST_CHARS
        } else {
            later_threshold
        };
        if self.buffer.chars().count() >= threshold {
            self.armed = true;
        }
    }

    /// Clears the unfinished sentence and its pending punctuation.
    fn clear(&mut self) {
        self.buffer.clear();
        self.pending_break = false;
        self.pending_dot = false;
        self.armed = false;
        self.pending_space = false;
    }

    /// Hands back the buffer as one sentence.
    fn take_sentence(&mut self) -> Option<String> {
        let sentence = self.buffer.trim().to_owned();
        self.clear();
        if sentence.is_empty() {
            None
        } else {
            self.first = false;
            Some(sentence)
        }
    }

    /// Cuts an overlong buffer at its last blank, or at its end.
    fn cut(&mut self) -> Option<String> {
        let leading = self.buffer.len() - self.buffer.trim_start().len();
        if leading > 0 {
            self.buffer.drain(..leading);
        }
        if self.buffer.chars().count() <= MAX_SENTENCE_CHARS {
            return None;
        }
        let cut = self
            .buffer
            .char_indices()
            .filter(|(_, character)| character.is_whitespace())
            .map(|(index, _)| index)
            .next_back()
            .unwrap_or(self.buffer.len());
        let sentence = self.buffer[..cut].trim().to_owned();
        let rest_start = self.buffer[cut..]
            .char_indices()
            .find(|(_, character)| !character.is_whitespace())
            .map_or(self.buffer.len(), |(offset, _)| cut + offset);
        self.buffer.drain(..rest_start);
        self.pending_break = false;
        self.pending_dot = false;
        self.armed = false;
        self.pending_space = false;
        if sentence.is_empty() {
            None
        } else {
            self.first = false;
            Some(sentence)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_SENTENCE_CHARS, MIN_SENTENCE_CHARS, SentenceSplitter};

    #[test]
    fn the_first_sentence_completes_early_and_later_ones_keep_their_threshold() {
        let mut splitter = SentenceSplitter::new();
        assert!(
            splitter.push("今天天气真的很").is_empty(),
            "too short to speak"
        );
        let sentences = splitter.push("不错，我们一起出去走走吧。然后");
        assert_eq!(sentences, vec!["今天天气真的很不错，".to_owned()]);
        let sentences = splitter.push("再回来。");
        assert!(
            sentences.is_empty(),
            "a later sentence shorter than the threshold waits for its tail"
        );
        assert_eq!(
            splitter.finish().as_deref(),
            Some("我们一起出去走走吧。然后再回来。")
        );
        assert_eq!(splitter.finish(), None, "nothing is left twice");
    }

    #[test]
    fn later_sentences_need_longer_sentence_and_clause_breaks() {
        let mut splitter = SentenceSplitter::new();
        assert_eq!(
            splitter.push("First clause, "),
            vec!["First clause,".to_owned()],
            "the first sentence completes at a comma"
        );
        assert!(
            splitter.push("Short tail. ").is_empty(),
            "a later short sentence end does not complete"
        );
        assert!(
            splitter.push("A short clause, ").is_empty(),
            "a later clause break needs sixty characters"
        );
        splitter.reset();
        assert_eq!(
            splitter.push("First clause, "),
            vec!["First clause,".to_owned()]
        );
        let long = "A later sentence that is comfortably longer than thirty-two characters. ";
        let sentences = splitter.push(long);
        assert_eq!(sentences.len(), 1);
        assert_eq!(sentences[0], long.trim());
        assert!(sentences[0].chars().count() >= MIN_SENTENCE_CHARS);
        assert!(splitter.finish().is_none());

        splitter.reset();
        assert_eq!(
            splitter.push("Short again, "),
            vec!["Short again,".to_owned()],
            "reset makes the first sentence aggressive again"
        );
    }

    #[test]
    fn english_sentences_keep_closing_marks_and_short_clauses() {
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push("Hi, this is a longer answer! Great.");
        assert_eq!(
            sentences,
            vec!["Hi, this is a longer answer!".to_owned()],
            "a short clause stays; the exclamation completes once its follower is read"
        );
        assert_eq!(splitter.finish().as_deref(), Some("Great."));
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push("He said \"hello there\" and left.");
        assert_eq!(sentences.len(), 0);
        assert_eq!(
            splitter.finish().as_deref(),
            Some("He said \"hello there\" and left.")
        );
    }

    #[test]
    fn consecutive_marks_stay_with_their_sentence() {
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push("你真的确定要这样做吗？！我");
        assert_eq!(sentences, vec!["你真的确定要这样做吗？！".to_owned()]);
        let sentences = splitter.push("不同意。");
        assert!(sentences.is_empty());
        assert_eq!(splitter.finish().as_deref(), Some("我不同意。"));
    }

    #[test]
    fn line_breaks_complete_sentences_and_collapse_otherwise() {
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push("第一行已经足够长的内容\n第二行\n短");
        assert_eq!(sentences, vec!["第一行已经足够长的内容".to_owned()]);
        assert_eq!(splitter.finish().as_deref(), Some("第二行 短"));
    }

    #[test]
    fn an_unpunctuated_buffer_is_cut_at_its_last_blank() {
        let mut splitter = SentenceSplitter::new();
        let long = "word ".repeat(40);
        let sentences = splitter.push(&long);
        let first = sentences.first().expect("an overlong buffer is cut");
        assert!(
            first.chars().count() >= 100 && !first.ends_with(' '),
            "the cut lands at a blank and trims it: {first:?}"
        );
        assert!(first.chars().count() <= MAX_SENTENCE_CHARS);
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push(&"字".repeat(MAX_SENTENCE_CHARS + 5));
        assert_eq!(
            sentences.first().map(|sentence| sentence.chars().count()),
            Some(MAX_SENTENCE_CHARS + 1),
            "no blank means the buffer is cut as soon as it outgrows the cap"
        );
        assert_eq!(
            splitter.finish().map(|sentence| sentence.chars().count()),
            Some(4),
            "the rest stays buffered"
        );
    }

    #[test]
    fn leading_whitespace_before_an_unspaced_run_does_not_stall_cut() {
        let mut splitter = SentenceSplitter::new();
        let input = format!("   {}", "a".repeat(MAX_SENTENCE_CHARS + 5));
        let sentences = splitter.push(&input);
        assert_eq!(
            sentences,
            vec!["a".repeat(MAX_SENTENCE_CHARS + 1)],
            "leading whitespace is drained before cutting an overlong unspaced run"
        );
        assert_eq!(splitter.finish(), Some("aaaa".to_owned()));
    }

    #[test]
    fn deltas_may_split_a_mark_and_empty_input_yields_nothing() {
        let mut splitter = SentenceSplitter::new();
        assert!(splitter.push("").is_empty());
        let mut sentences = Vec::new();
        for piece in ["这是一个足够长的句子", "。", "尾巴"] {
            sentences.extend(splitter.push(piece));
        }
        assert_eq!(sentences, vec!["这是一个足够长的句子。".to_owned()]);
        assert_eq!(splitter.finish().as_deref(), Some("尾巴"));
        splitter.reset();
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn periods_break_only_before_whitespace_or_a_line_end() {
        let mut splitter = SentenceSplitter::new();
        assert_eq!(
            splitter.push("The model is v3.5 now. Visit README.md for details."),
            vec!["The model is v3.5 now.".to_owned()],
            "v3.5 and README.md keep their dots inside the sentence"
        );
        assert_eq!(
            splitter.finish().as_deref(),
            Some("Visit README.md for details.")
        );

        let mut splitter = SentenceSplitter::new();
        assert_eq!(
            splitter.push("Version v3.5.\nNext line."),
            vec!["Version v3.5.".to_owned()],
            "a line-end period still ends the sentence"
        );
        assert_eq!(splitter.finish().as_deref(), Some("Next line."));

        let mut splitter = SentenceSplitter::new();
        assert_eq!(
            splitter.push("Open file.txt and version 3.14 quickly."),
            Vec::<String>::new(),
            "a filename and a decimal do not end the sentence"
        );
        assert_eq!(
            splitter.finish().as_deref(),
            Some("Open file.txt and version 3.14 quickly.")
        );

        let mut splitter = SentenceSplitter::new();
        assert_eq!(
            splitter.push("Upgrade to Version.V2 and read "),
            Vec::<String>::new(),
            "Version.V2 keeps its dot"
        );
        assert_eq!(
            splitter.push("foo.中文 now."),
            Vec::<String>::new(),
            "a period before CJK text does not break the sentence"
        );
        assert_eq!(
            splitter.finish().as_deref(),
            Some("Upgrade to Version.V2 and read foo.中文 now.")
        );

        // A streamed chunk boundary right after a period without whitespace
        // keeps the next chunk in the same sentence.
        let mut splitter = SentenceSplitter::new();
        assert_eq!(
            splitter.push("The model is ready speak."),
            Vec::<String>::new()
        );
        assert_eq!(
            splitter.push("Another sentence follows."),
            Vec::<String>::new(),
            "a period before a letter is part of the token, not a sentence break"
        );
        assert_eq!(
            splitter.finish().as_deref(),
            Some("The model is ready speak.Another sentence follows.")
        );

        let mut splitter = SentenceSplitter::new();
        assert_eq!(
            splitter.push("The first sentence is long enough. "),
            vec!["The first sentence is long enough.".to_owned()],
            "whitespace after the period completes the sentence"
        );
        assert_eq!(
            splitter.push("Then the next one."),
            Vec::<String>::new(),
            "the next sentence waits for its own punctuation"
        );
        assert_eq!(splitter.finish().as_deref(), Some("Then the next one."));
    }
}
