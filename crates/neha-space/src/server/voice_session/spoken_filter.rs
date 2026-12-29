//! The spoken filter: the streaming Markdown to speech bridge between a Run's
//! text deltas and the sentence splitter.
//!
//! A listener hears prose, not a code block, a Markdown table, or a long bare
//! URL or path. The filter follows the line and block shape of the streamed
//! reply as it arrives, drops those blocks whole, and hands only the remaining
//! prose to the splitter. It keeps no record and reaches no Provider: every
//! decision depends only on the characters fed to it, so a delta may split a
//! fence, a table row, or a link at any character.

use super::sentence::SentenceSplitter;

/// A bare token longer than this that names a URL or a path is not spoken.
const OVERLONG_LINK_CHARS: usize = 40;

/// The shortest run that opens or closes a code fence.
const MIN_FENCE_CHARS: usize = 3;

/// What the filter is reading right now.
#[derive(Debug, Default, PartialEq, Eq)]
enum Mode {
    /// At a line start outside a skipped block; the line is not classified yet.
    #[default]
    LineStart,
    /// Reading the first run of backticks or tildes at a line start.
    FenceProbe,
    /// Inside a prose line.
    Prose,
    /// Skipping the rest of a table row.
    TableRow,
    /// Inside a code block, skipping the rest of the opening (info string) line.
    CodeOpening,
    /// Inside a code block, at a line start, checking for the closing fence.
    CodeLineStart,
    /// Inside a code block, a line has looked like a closing fence so far.
    CodeClosing,
    /// Inside a code block, skipping the rest of a content line.
    CodeContent,
}

/// The code fence one block opened with.
#[derive(Clone, Copy, Debug)]
struct Fence {
    /// `` ` `` or `~`.
    marker: char,
    /// How many marker characters opened the block; a closing fence needs at
    /// least as many.
    length: usize,
}

/// Filters one streamed reply into the prose a listener should hear.
#[derive(Debug, Default)]
pub(crate) struct SpokenFilter {
    mode: Mode,
    /// Whitespace buffered before a line's first content character.
    line_head: String,
    /// The marker family the current line's first run is made of.
    probe_marker: char,
    /// How many marker characters the current run has.
    probe_run: usize,
    /// The fence of the open code block, when there is one.
    fence: Option<Fence>,
    /// The bare token still being read; it is emitted once its end is known.
    token: String,
    /// The current token turned out to be an overlong link and is dropped.
    token_dropped: bool,
    /// A skipped table block ended; the next content needs a line break first.
    block_break: bool,
}

impl SpokenFilter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Feeds one text delta and returns the prose that is safe to speak so
    /// far. A bare token at the end of the delta waits for its end; the rest
    /// of the prose flows at once.
    pub(crate) fn push(&mut self, delta: &str) -> String {
        let mut out = String::new();
        for character in delta.chars() {
            self.push_char(character, &mut out);
        }
        out
    }

    /// Flushes the text a pause in the stream leaves buffered, without
    /// forgetting an open code block or table row: a later delta continues
    /// exactly where this one stopped, and an unclosed block never leaks.
    pub(crate) fn finish(&mut self) -> String {
        let mut out = String::new();
        match self.mode {
            Mode::Prose => self.flush_token(&mut out),
            Mode::LineStart => {
                self.flush_block_break(&mut out);
                out.push_str(&self.line_head);
                self.line_head.clear();
            }
            // A probe, a table row, or a code line may continue in a later
            // delta; what it buffered is not prose and stays withheld.
            _ => {}
        }
        out
    }

    /// Forgets every unfinished line, block, and token.
    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }

    fn push_char(&mut self, character: char, out: &mut String) {
        match self.mode {
            Mode::LineStart => self.line_start_char(character, out),
            Mode::FenceProbe => self.fence_probe_char(character, out),
            Mode::Prose => self.prose_char(character, out),
            Mode::TableRow => {
                if character == '\n' {
                    // The table may continue on the next line; the separating
                    // break waits until a non-table line starts.
                    self.block_break = true;
                    self.mode = Mode::LineStart;
                    self.line_head.clear();
                }
            }
            Mode::CodeOpening => {
                if character == '\n' {
                    self.mode = Mode::CodeLineStart;
                    self.line_head.clear();
                    self.probe_run = 0;
                }
            }
            Mode::CodeLineStart => self.code_line_start_char(character, out),
            Mode::CodeClosing => {
                if character == '\n' {
                    self.close_fence(out);
                } else if !character.is_whitespace() {
                    self.mode = Mode::CodeContent;
                }
            }
            Mode::CodeContent => {
                if character == '\n' {
                    self.mode = Mode::CodeLineStart;
                    self.line_head.clear();
                    self.probe_run = 0;
                }
            }
        }
    }

    fn line_start_char(&mut self, character: char, out: &mut String) {
        if character == '\n' {
            self.flush_block_break(out);
            out.push_str(&self.line_head);
            self.line_head.clear();
            out.push('\n');
            return;
        }
        if character.is_whitespace() {
            self.line_head.push(character);
            return;
        }
        match character {
            '`' | '~' => {
                self.probe_marker = character;
                self.probe_run = 1;
                self.mode = Mode::FenceProbe;
            }
            '|' => {
                // A table row (a data row or its separator row) is skipped
                // whole, including the indentation before it.
                self.mode = Mode::TableRow;
                self.line_head.clear();
            }
            _ => {
                self.flush_block_break(out);
                out.push_str(&self.line_head);
                self.line_head.clear();
                self.mode = Mode::Prose;
                self.prose_char(character, out);
            }
        }
    }

    fn fence_probe_char(&mut self, character: char, out: &mut String) {
        if character == self.probe_marker {
            self.probe_run += 1;
            return;
        }
        if self.probe_run >= MIN_FENCE_CHARS {
            // The rest of this line is the fence's info string and is not
            // spoken. The fence's length is the whole opening run, so a
            // closing run must be at least as long.
            self.fence = Some(Fence {
                marker: self.probe_marker,
                length: self.probe_run,
            });
            self.line_head.clear();
            self.probe_run = 0;
            self.flush_block_break(out);
            if character == '\n' {
                self.mode = Mode::CodeLineStart;
                self.line_head.clear();
            } else {
                self.mode = Mode::CodeOpening;
            }
            return;
        }
        // One or two marks are ordinary prose; give them back and read the
        // character that ended the run as prose too.
        self.flush_block_break(out);
        out.push_str(&self.line_head);
        self.line_head.clear();
        for _ in 0..self.probe_run {
            out.push(self.probe_marker);
        }
        self.probe_run = 0;
        self.mode = Mode::Prose;
        self.prose_char(character, out);
    }

    fn code_line_start_char(&mut self, character: char, out: &mut String) {
        let Some(fence) = self.fence else {
            self.mode = Mode::LineStart;
            self.line_start_char(character, out);
            return;
        };
        if self.probe_run == 0 {
            if character == '\n' {
                self.line_head.clear();
                return;
            }
            if character.is_whitespace() {
                self.line_head.push(character);
                return;
            }
            if character == fence.marker {
                self.probe_run = 1;
                return;
            }
            self.mode = Mode::CodeContent;
            return;
        }
        if character == fence.marker {
            self.probe_run += 1;
            return;
        }
        if character == '\n' {
            if self.probe_run >= fence.length {
                self.close_fence(out);
            } else {
                // Too short to close: it was a content line.
                self.probe_run = 0;
                self.line_head.clear();
            }
            return;
        }
        if self.probe_run >= fence.length && character.is_whitespace() {
            // A closing fence may carry trailing whitespace only.
            self.mode = Mode::CodeClosing;
            return;
        }
        self.mode = Mode::CodeContent;
    }

    fn close_fence(&mut self, out: &mut String) {
        self.fence = None;
        self.mode = Mode::LineStart;
        self.line_head.clear();
        self.probe_run = 0;
        // Separate the prose after the block from the prose before it.
        out.push('\n');
    }

    fn prose_char(&mut self, character: char, out: &mut String) {
        if character == '\n' {
            self.flush_token(out);
            out.push('\n');
            self.mode = Mode::LineStart;
            self.line_head.clear();
            self.probe_run = 0;
            return;
        }
        if character.is_whitespace() {
            self.flush_token(out);
            out.push(character);
            return;
        }
        if !character.is_ascii() {
            // URLs and paths are ASCII tokens; a character of another script
            // ends the token, so CJK prose flows without waiting for a space
            // and a slash inside it never looks like a path.
            self.flush_token(out);
            out.push(character);
            return;
        }
        self.push_token_char(character);
    }

    fn push_token_char(&mut self, character: char) {
        if self.token_dropped {
            return;
        }
        self.token.push(character);
        if self.token.len() > OVERLONG_LINK_CHARS && is_bare_link(&self.token) {
            self.token.clear();
            self.token_dropped = true;
        }
    }

    fn flush_token(&mut self, out: &mut String) {
        if self.token_dropped {
            self.token_dropped = false;
            self.token.clear();
            return;
        }
        if !self.token.is_empty() {
            let token = std::mem::take(&mut self.token);
            match without_bare_uuidv7s(&token) {
                Some(cleaned) => out.push_str(&cleaned),
                None => out.push_str(&token),
            }
        }
    }

    fn flush_block_break(&mut self, out: &mut String) {
        if self.block_break {
            out.push('\n');
            self.block_break = false;
        }
    }
}

/// Whether one bare token starts like a URL or a file path.
///
/// Only a token that begins with a URL scheme, `www.`, a rooted path (`/`,
/// `~/`, `./`, `../`, `\\`), or a Windows drive path is a bare link. A
/// Markdown link's `[text](url)` token or a prose token that merely contains
/// a slash is left to the existing inline cleanup, so its anchor text is
/// kept.
fn is_bare_link(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("www.")
        || lower.starts_with('/')
        || lower.starts_with("~/")
        || lower.starts_with("./")
        || lower.starts_with("../")
        || lower.starts_with("\\\\")
    {
        return true;
    }
    if let Some(index) = lower.find("://") {
        return index > 0
            && lower[..index]
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'));
    }
    let bytes = lower.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Removes canonical lowercase UUIDv7 tokens from one bare prose token.
///
/// UUIDv7 values are short enough to pass the overlong-link filter, yet
/// reading thirty-six random hex characters aloud is noise. A UUID inside a
/// Markdown link or URL token is left to the inline cleanup, and adjacent
/// hex digits or hyphens keep an embedded identifier from matching. Returns
/// `None` when the token carries no bare UUIDv7.
fn without_bare_uuidv7s(token: &str) -> Option<String> {
    if token.starts_with('[') || token.contains("](") || token.contains("://") {
        return None;
    }
    let bytes = token.as_bytes();
    let mut out = String::with_capacity(token.len());
    let mut changed = false;
    let mut index = 0;
    while index < bytes.len() {
        let end = index + 36;
        if end <= bytes.len()
            && token.is_char_boundary(index)
            && token.is_char_boundary(end)
            && !(index > 0 && is_bare_identifier_byte(bytes[index - 1]))
            && !(end < bytes.len() && is_bare_identifier_byte(bytes[end]))
            && token[index..end].parse::<neha::id::Id>().is_ok()
        {
            changed = true;
            index = end;
            continue;
        }
        let Some(character) = token[index..].chars().next() else {
            break;
        };
        out.push(character);
        index += character.len_utf8();
    }
    changed.then_some(out)
}

fn is_bare_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_hexdigit() || byte == b'-'
}

/// The sentence splitter and the spoken filter together, so every place that
/// resets one resets both.
#[derive(Debug)]
pub(crate) struct SpokenStream {
    filter: SpokenFilter,
    splitter: SentenceSplitter,
}

impl SpokenStream {
    pub(crate) fn new() -> Self {
        Self {
            filter: SpokenFilter::new(),
            splitter: SentenceSplitter::new(),
        }
    }

    /// Feeds one text delta and returns the sentences it completed.
    pub(crate) fn push(&mut self, delta: &str) -> Vec<String> {
        let filtered = self.filter.push(delta);
        self.splitter.push(&filtered)
    }

    /// Completes the unfinished sentence at a pause or the end of a reply.
    pub(crate) fn finish(&mut self) -> Vec<String> {
        let tail = self.filter.finish();
        let mut sentences = self.splitter.push(&tail);
        sentences.extend(self.splitter.finish());
        sentences
    }

    /// Forgets the unfinished sentence, line, and block.
    pub(crate) fn reset(&mut self) {
        self.filter.reset();
        self.splitter.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::{SpokenFilter, SpokenStream};

    /// Feeds `text` one character at a time, the strongest split a delta can
    /// make of a fence, a table row, or a link.
    fn feed_by_char(filter: &mut SpokenFilter, text: &str) -> String {
        let mut out = String::new();
        for character in text.chars() {
            out.push_str(&filter.push(&character.to_string()));
        }
        out.push_str(&filter.finish());
        out
    }

    /// Feeds `text` whole and returns what the filter emitted.
    fn feed_whole(text: &str) -> String {
        let mut filter = SpokenFilter::new();
        let mut out = filter.push(text);
        out.push_str(&filter.finish());
        out
    }

    #[test]
    fn prose_flows_in_english_and_chinese() {
        let mut filter = SpokenFilter::new();
        assert_eq!(filter.push("Hello "), "Hello ", "a finished word flows");
        assert_eq!(filter.push("world."), "", "a bare token waits for its end");
        assert_eq!(filter.finish(), "world.");
        assert_eq!(filter.finish(), "", "nothing is flushed twice");

        let mut filter = SpokenFilter::new();
        assert_eq!(
            filter.push("今天天气真的很不错，"),
            "今天天气真的很不错，",
            "Chinese prose does not wait for a word boundary"
        );
        assert_eq!(filter.push("我们出去走走吧。"), "我们出去走走吧。");
        assert_eq!(filter.finish(), "");
    }

    #[test]
    fn a_fenced_code_block_is_skipped_and_its_prose_returns() {
        let reply = "Intro paragraph long enough.\n\
                     ```rust\n\
                     fn main() {\n\
                         println!(\"hi\");\n\
                     }\n\
                     ```\n\
                     Outro paragraph.\n";
        let expected = "Intro paragraph long enough.\n\nOutro paragraph.\n";
        assert_eq!(feed_whole(reply), expected);
        assert_eq!(
            feed_by_char(&mut SpokenFilter::new(), reply),
            expected,
            "a delta may split the fence and its info string at any character"
        );
    }

    #[test]
    fn a_longer_fence_needs_an_equally_long_close() {
        let reply = "Before the block.\n\
                     ````markdown\n\
                     ```js\n\
                     const code = \"is skipped\";\n\
                     ```\n\
                     ````\n\
                     After the block.\n";
        let expected = "Before the block.\n\nAfter the block.\n";
        assert_eq!(feed_whole(reply), expected);
        assert_eq!(feed_by_char(&mut SpokenFilter::new(), reply), expected);
    }

    #[test]
    fn tilde_fences_and_unclosed_blocks_never_leak() {
        let closed = "~~~text\nsecret line\n~~~\nVisible sentence.\n";
        assert_eq!(feed_whole(closed), "\nVisible sentence.\n");

        let unclosed = "Visible first.\n```rust\nlet secret = 1;\n// still code";
        assert_eq!(
            feed_whole(unclosed),
            "Visible first.\n",
            "an unclosed block is dropped to the end"
        );

        let split = "Visible first.\n```rust\nlet secret = 1;";
        let mut filter = SpokenFilter::new();
        assert_eq!(filter.push(split), "Visible first.\n");
        assert_eq!(
            filter.finish(),
            "",
            "a pause inside the block releases nothing from it"
        );
        assert_eq!(
            filter.push("\n```\nVisible again.\n"),
            "\nVisible again.\n",
            "the block still closes after a pause"
        );
    }

    #[test]
    fn table_rows_and_separator_rows_are_skipped_as_one_block() {
        let reply = "Intro line.\n\
                     | Name | Value |\n\
                     | --- | --- |\n\
                     | alpha | 1 |\n\
                     | beta | 2 |\n\
                     Outro line.\n";
        let expected = "Intro line.\n\nOutro line.\n";
        assert_eq!(feed_whole(reply), expected);
        assert_eq!(feed_by_char(&mut SpokenFilter::new(), reply), expected);

        let indented = "  | a | b |\n  | --- | --- |\nAfter the table.\n";
        assert_eq!(feed_whole(indented), "\nAfter the table.\n");
    }

    #[test]
    fn a_table_row_split_across_a_pause_is_still_skipped() {
        let mut filter = SpokenFilter::new();
        assert_eq!(filter.push("| alpha |"), "");
        assert_eq!(filter.finish(), "", "an unfinished row stays withheld");
        assert_eq!(
            filter.push(" beta |\nVisible.\n"),
            "\nVisible.\n",
            "the rest of the row is skipped before the block ends"
        );
    }

    #[test]
    fn overlong_bare_links_and_paths_are_dropped_but_short_ones_speak() {
        let url = "https://example.com/a/very/long/path/that/keeps/going/on/and/on";
        let path = "/usr/local/share/some/really/long/path/to/a/file.txt";
        let www = "www.example.com/a/very/long/path/that/keeps/going/on/and/on";
        let windows = "C:\\Users\\someone\\a\\very\\long\\path\\to\\a\\file.txt";
        assert!(url.len() > 40 && path.len() > 40 && www.len() > 40 && windows.len() > 40);

        let reply = format!("See {url} and {path} and {www} and {windows} now.");
        let spoken = feed_whole(&reply);
        for dropped in ["https", "/usr", "www.", "Users"] {
            assert!(!spoken.contains(dropped), "{dropped:?} leaked: {spoken:?}");
        }
        assert!(spoken.contains("See"), "{spoken:?}");
        assert!(spoken.contains("now."), "{spoken:?}");
        assert_eq!(
            feed_by_char(&mut SpokenFilter::new(), &reply),
            spoken,
            "a delta may split a link at any character"
        );

        let short = "See https://example.com now.";
        assert_eq!(
            feed_whole(short),
            "See https://example.com now.",
            "a short URL is still spoken"
        );
        let long_word = "a".repeat(60);
        assert_eq!(
            feed_whole(&long_word),
            long_word,
            "a long word without link punctuation is spoken"
        );
    }

    #[test]
    fn markdown_links_keep_their_anchor_and_other_scripts_are_token_boundaries() {
        // A Markdown link's URL is not a bare token: the filter must not drop
        // the whole `[anchor](url)` word and lose the anchor text.
        for reply in [
            "Read [the documentation](https://docs.example.com/guide/with/a/very/long/path) for more.",
            "[README](https://github.com/org/repo/blob/main/docs/README.md) explains it.",
        ] {
            assert_eq!(
                feed_whole(reply),
                reply,
                "the Markdown link reaches the inline cleanup intact"
            );
            assert_eq!(
                feed_by_char(&mut SpokenFilter::new(), reply),
                reply,
                "a delta may split the Markdown link at any character"
            );
        }

        // A slash inside Chinese/Japanese prose is punctuation, not the start
        // of a long bare path: the sentence must survive whole, whether it is
        // split by delta or not.
        for reply in [
            "根据今年的数据，亚洲/太平洋地区的增长尤为显著，这给投资者带来了新的机会和挑战，也带来了更多的不确定性和风险。",
            "根据2024年的数据，亚洲/太平洋地区的增长尤为显著，这给投资者带来了新的机会和挑战。",
            "客户端/服务端之间的 TCP/IP 连接需要重新建立，然后再继续处理后面的请求和响应。",
        ] {
            assert_eq!(feed_whole(reply), reply, "{reply}");
            assert_eq!(
                feed_by_char(&mut SpokenFilter::new(), reply),
                reply,
                "{reply}"
            );
        }
    }

    #[test]
    fn bare_uuidv7_tokens_are_dropped_but_ordinary_tokens_speak() {
        let id = "01890a5d-ac96-774b-bcce-b302099a8059";
        let reply = format!("Open thread {id} and continue.");
        let spoken = feed_whole(&reply);
        assert!(!spoken.contains(id), "{spoken:?}");
        assert!(spoken.contains("Open thread"), "{spoken:?}");
        assert!(spoken.contains("continue."), "{spoken:?}");
        assert_eq!(
            feed_by_char(&mut SpokenFilter::new(), &reply),
            spoken,
            "a delta may split the UUID at any character"
        );

        let wrapped = format!("See ({id}).");
        let spoken = feed_whole(&wrapped);
        assert!(!spoken.contains(id), "{spoken:?}");
        assert_eq!(
            feed_by_char(&mut SpokenFilter::new(), &wrapped),
            spoken,
            "wrapped punctuation survives a split UUID too"
        );

        let hex = "a".repeat(36);
        let uuidv4 = "01890a5d-ac96-474b-bcce-b302099a8057";
        let upper = id.to_uppercase();
        let embedded = format!("pre{id} {id}-tail");
        let ordinary = format!("release-2026 {hex} {uuidv4} {upper} {embedded}.");
        assert_eq!(
            feed_whole(&ordinary),
            ordinary,
            "hex runs, UUIDv4s, uppercase UUIDs, and embedded IDs still speak"
        );
        assert_eq!(feed_by_char(&mut SpokenFilter::new(), &ordinary), ordinary);

        let markdown_link = format!("[doc](https://example.com/{id})");
        assert_eq!(
            feed_whole(&markdown_link),
            markdown_link,
            "a Markdown link URL keeps its target intact"
        );
    }

    #[test]
    fn a_reply_of_only_code_or_tables_completes_no_sentence() {
        let mut stream = SpokenStream::new();
        let sentences = stream.push("```rust\nfn main() {}\n```\n");
        assert!(sentences.is_empty(), "{sentences:?}");
        assert!(stream.finish().is_empty());

        let mut stream = SpokenStream::new();
        let sentences = stream.push("| a | b |\n| --- | --- |\n| 1 | 2 |\n");
        assert!(sentences.is_empty(), "{sentences:?}");
        assert!(stream.finish().is_empty());
    }

    #[test]
    fn prose_around_a_code_block_reaches_the_splitter() {
        let reply = "Here is the summary of the change.\n\
                     ```rust\n\
                     fn main() {\n\
                         println!(\"hello\");\n\
                     }\n\
                     ```\n\
                     | Name | Value |\n\
                     | --- | --- |\n\
                     | alpha | 1 |\n\
                     That is all you need to know.";
        let mut stream = SpokenStream::new();
        let mut sentences = stream.push(reply);
        sentences.extend(stream.finish());
        assert_eq!(
            sentences,
            vec![
                "Here is the summary of the change.".to_owned(),
                "That is all you need to know.".to_owned(),
            ]
        );

        let mut split = SpokenStream::new();
        let mut sentences = Vec::new();
        for character in reply.chars() {
            sentences.extend(split.push(&character.to_string()));
        }
        sentences.extend(split.finish());
        assert_eq!(
            sentences,
            vec![
                "Here is the summary of the change.".to_owned(),
                "That is all you need to know.".to_owned(),
            ],
            "split deltas produce the same sentences"
        );
    }

    #[test]
    fn reset_forgets_an_open_block_and_a_pending_token() {
        let mut filter = SpokenFilter::new();
        assert_eq!(filter.push("```rust\ncode"), "");
        assert_eq!(filter.push("more"), "");
        filter.reset();
        assert_eq!(filter.push("Fresh text."), "Fresh ");
        assert_eq!(filter.finish(), "text.");
        let mut filter = SpokenFilter::new();
        assert_eq!(filter.push("Open"), "");
        filter.reset();
        assert_eq!(filter.push("Closed."), "");
        assert_eq!(filter.finish(), "Closed.");
    }
}
