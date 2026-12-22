//! The sentence splitter: the buffer that decides when a reply's streamed
//! text is complete enough to speak.

/// The shortest buffer a punctuation mark completes.
const MIN_SENTENCE_CHARS: usize = 10;

/// The longest buffer kept without a punctuation mark.
const MAX_SENTENCE_CHARS: usize = 120;

/// The punctuation marks that end a sentence.
const BREAKERS: [char; 14] = [
    '。', '！', '？', '；', '，', '、', '.', '!', '?', ',', ';', ':', '：', '…',
];

/// The marks that belong to the punctuation before them.
const CLOSERS: [char; 10] = ['”', '’', '」', '』', '）', ')', '】', ']', '》', '"'];

/// Returns whether one character ends a sentence.
fn is_breaker(character: char) -> bool {
    BREAKERS.contains(&character)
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
#[derive(Debug, Default)]
pub(crate) struct SentenceSplitter {
    buffer: String,
    /// A punctuation mark ended the buffer; the next character decides
    /// whether the sentence is complete.
    pending_break: bool,
    /// The pending break sits at or past the minimum length.
    armed: bool,
    /// The pending break was a line break, which never joins a sentence.
    pending_space: bool,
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
            match character {
                '\r' => {}
                '\n' => {
                    self.pending_break = true;
                    self.pending_space = true;
                    if self.buffer.chars().count() >= MIN_SENTENCE_CHARS {
                        self.armed = true;
                    }
                }
                character if is_breaker(character) => {
                    self.buffer.push(character);
                    self.pending_break = true;
                    if self.buffer.chars().count() >= MIN_SENTENCE_CHARS {
                        self.armed = true;
                    }
                }
                character if is_closer(character) => {
                    self.buffer.push(character);
                }
                character => {
                    if self.pending_break {
                        if self.armed {
                            sentences.extend(self.take());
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
            }
        }
        sentences
    }

    /// Returns the unfinished sentence, when one is left.
    pub(crate) fn finish(&mut self) -> Option<String> {
        self.take()
    }

    /// Forgets the unfinished sentence.
    pub(crate) fn reset(&mut self) {
        self.buffer.clear();
        self.pending_break = false;
        self.armed = false;
        self.pending_space = false;
    }

    /// Hands back the buffer as one sentence.
    fn take(&mut self) -> Option<String> {
        let sentence = self.buffer.trim().to_owned();
        self.reset();
        (!sentence.is_empty()).then_some(sentence)
    }

    /// Cuts an overlong buffer at its last blank, or at its end.
    fn cut(&mut self) -> Option<String> {
        let cut = self
            .buffer
            .char_indices()
            .filter(|(_, character)| character.is_whitespace())
            .map(|(index, _)| index)
            .next_back()
            .unwrap_or(self.buffer.len());
        let sentence = self.buffer[..cut].to_owned();
        self.buffer.replace_range(..cut, "");
        self.pending_break = false;
        self.armed = false;
        self.pending_space = false;
        (!sentence.trim().is_empty()).then(|| sentence.trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_SENTENCE_CHARS, SentenceSplitter};

    #[test]
    fn chinese_sentences_complete_at_punctuation_after_ten_characters() {
        let mut splitter = SentenceSplitter::new();
        assert!(
            splitter.push("今天天气真的很").is_empty(),
            "too short to speak"
        );
        let sentences = splitter.push("不错，我们一起出去走走吧。然后");
        assert_eq!(
            sentences,
            vec![
                "今天天气真的很不错，".to_owned(),
                "我们一起出去走走吧。".to_owned()
            ],
            "the comma completes the first sentence; the next long one completes before the tail"
        );
        let sentences = splitter.push("再回来。");
        assert!(sentences.is_empty(), "the short tail waits for the finish");
        assert_eq!(splitter.finish().as_deref(), Some("然后再回来。"));
        assert_eq!(splitter.finish(), None, "nothing is left twice");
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
}
