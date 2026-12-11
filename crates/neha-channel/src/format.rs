//! Markdown downgrade and message pagination for channels that carry plain
//! text.
//!
//! WeChat renders plain text, so a Markdown reply is downgraded before it is
//! sent: headings lose their hashes, emphasis loses its markers, fenced code
//! keeps its body and indentation but loses its fences, links keep their label
//! and URL, and tables become one pipe-joined line per row. The result is then
//! split on paragraph, code-block, or line boundaries so one `sendmessage`
//! request never exceeds the channel's character limit.

/// The largest number of Unicode characters one outbound message may carry.
pub const MESSAGE_CHAR_LIMIT: usize = 3500;

/// Converts Markdown to the plain text a WeChat message displays.
///
/// Blank-line runs collapse to one blank line, leading and trailing blank
/// lines are dropped, and every result line loses trailing whitespace.
pub fn markdown_to_plain(markdown: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut fence: Option<&'static str> = None;
    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
            } else {
                // Code keeps its body and indentation verbatim.
                lines.push(raw_line.trim_end().to_owned());
            }
            continue;
        }
        if let Some(marker) = opening_fence(trimmed) {
            fence = Some(marker);
            continue;
        }
        if is_table_separator(raw_line) || is_horizontal_rule(trimmed) {
            continue;
        }
        let mut content = strip_blockquote(trimmed);
        if let Some(heading) = strip_heading(content) {
            content = heading;
        }
        if let Some(row) = table_row(content) {
            lines.push(strip_inline(&row).trim_end().to_owned());
            continue;
        }
        lines.push(strip_inline(content).trim_end().to_owned());
    }
    collapse_blank_lines(&lines)
}

/// Splits `text` into pages of at most `limit` Unicode characters.
///
/// A page boundary prefers a blank line, then a code-block boundary, then a
/// newline; only a line longer than `limit` is cut mid-line. Boundary
/// whitespace is dropped, and an empty input yields no pages.
pub fn split_message(text: &str, limit: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    if limit == 0 {
        return vec![text.to_owned()];
    }
    let mut pages = Vec::new();
    let mut rest = text;
    while rest.chars().count() > limit {
        let cut = split_point(rest, limit);
        let (left, right) = rest.split_at(cut);
        let page = left.trim_end();
        if !page.is_empty() {
            pages.push(page.to_owned());
        }
        rest = right.trim_start_matches('\n');
        if rest.is_empty() {
            return pages;
        }
    }
    let page = rest.trim_end();
    if !page.is_empty() {
        pages.push(page.to_owned());
    }
    pages
}

/// Downgrades `markdown` to plain text and pages it for one channel reply.
///
/// When the result needs more than one page, every page gains a ` [i/N]`
/// footer and the content is re-split so the footer never pushes a page past
/// [`MESSAGE_CHAR_LIMIT`].
pub fn paginate(markdown: &str) -> Vec<String> {
    let plain = markdown_to_plain(markdown);
    if plain.is_empty() {
        return Vec::new();
    }
    let mut limit = MESSAGE_CHAR_LIMIT;
    let mut pages = split_message(&plain, limit);
    for _ in 0..16 {
        if pages.len() <= 1 {
            return pages;
        }
        let footer = format!(" [{}/{}]", pages.len(), pages.len());
        let next = MESSAGE_CHAR_LIMIT.saturating_sub(footer.chars().count());
        if next == 0 || next >= limit {
            break;
        }
        limit = next;
        pages = split_message(&plain, limit);
    }
    if pages.len() <= 1 {
        return pages;
    }
    let total = pages.len();
    pages
        .into_iter()
        .enumerate()
        .map(|(index, mut page)| {
            page.push_str(&format!(" [{}/{}]", index + 1, total));
            page
        })
        .collect()
}

/// Returns the byte offset just past the first `limit` characters.
fn char_prefix_end(text: &str, limit: usize) -> usize {
    text.char_indices()
        .nth(limit)
        .map_or(text.len(), |(index, _)| index)
}

/// Chooses the byte offset at which one page ends.
fn split_point(text: &str, limit: usize) -> usize {
    let prefix_end = char_prefix_end(text, limit);
    let mut in_code = false;
    let mut fence: Option<&'static str> = None;
    let mut blank_cut = 0;
    let mut fence_cut = 0;
    let mut newline_cut = 0;
    let mut offset = 0;
    for segment in text.split_inclusive('\n') {
        let start = offset;
        let end = start + segment.len();
        offset = end;
        if start >= prefix_end {
            break;
        }
        let line = segment.strip_suffix('\n').unwrap_or(segment);
        let trimmed = line.trim_start();
        if in_code {
            if fence.is_some_and(|marker| trimmed.starts_with(marker)) {
                in_code = false;
                fence = None;
                if end <= prefix_end {
                    fence_cut = end;
                }
            }
            continue;
        }
        if let Some(marker) = opening_fence(trimmed) {
            fence = Some(marker);
            in_code = true;
            if start <= prefix_end {
                fence_cut = start;
            }
            continue;
        }
        if trimmed.is_empty() {
            if end <= prefix_end {
                blank_cut = end;
            }
        } else if end <= prefix_end {
            newline_cut = end;
        }
    }
    if blank_cut > 0 {
        blank_cut
    } else if fence_cut > 0 {
        fence_cut
    } else if newline_cut > 0 {
        newline_cut
    } else {
        prefix_end
    }
}

/// Returns the fence marker that opens a fenced code block on this line.
fn opening_fence(trimmed: &str) -> Option<&'static str> {
    if trimmed.starts_with("```") {
        Some("```")
    } else if trimmed.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

/// Strips leading blockquote markers.
fn strip_blockquote(mut text: &str) -> &str {
    loop {
        let Some(rest) = text.strip_prefix('>') else {
            return text;
        };
        text = rest.strip_prefix(' ').unwrap_or(rest);
    }
}

/// Returns the heading text when the line is an ATX heading.
fn strip_heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    if rest.is_empty() {
        return Some(rest);
    }
    rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))
}

/// Returns whether the line is a table row whose cells are only separators.
fn is_table_separator(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.starts_with('|') && !trimmed.ends_with('|') {
        return false;
    }
    let cells = trimmed
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect::<Vec<_>>();
    !cells.is_empty() && cells.iter().all(|cell| is_separator_cell(cell))
}

/// Returns whether one table cell is a `---` separator with optional colon.
fn is_separator_cell(cell: &str) -> bool {
    let dashes = cell.trim_matches(':');
    dashes.len() >= 3 && dashes.chars().all(|character| character == '-')
}

/// Returns whether the line is a thematic break.
fn is_horizontal_rule(trimmed: &str) -> bool {
    let compact = trimmed
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<Vec<_>>();
    if compact.len() < 3 {
        return false;
    }
    compact.iter().all(|character| *character == '-')
        || compact.iter().all(|character| *character == '*')
        || compact.iter().all(|character| *character == '_')
}

/// Converts one outer-pipe table row into its plain-text form.
fn table_row(trimmed: &str) -> Option<String> {
    if !trimmed.starts_with('|') || trimmed.matches('|').count() < 2 {
        return None;
    }
    let cells = trimmed
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect::<Vec<_>>();
    Some(cells.join(" | "))
}

/// Drops Markdown inline markers, keeping code spans and link targets.
fn strip_inline(text: &str) -> String {
    let chars = text.chars().collect::<Vec<_>>();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if index + 1 < chars.len() => {
                out.push(chars[index + 1]);
                index += 2;
            }
            '`' => {
                let run = count_run(&chars, index, '`');
                if let Some(end) = find_code_span_end(&chars, index + run, run) {
                    let inner = chars[index + run..end].iter().collect::<String>();
                    out.push_str(strip_code_padding(&inner));
                    index = end + run;
                } else {
                    for _ in 0..run {
                        out.push('`');
                    }
                    index += run;
                }
            }
            '!' if chars.get(index + 1) == Some(&'[') => {
                if let Some((label, url, end)) = parse_link(&chars, index + 1) {
                    push_link(&mut out, &label, &url);
                    index = end;
                } else {
                    out.push('!');
                    index += 1;
                }
            }
            '[' => {
                if let Some((label, url, end)) = parse_link(&chars, index) {
                    push_link(&mut out, &label, &url);
                    index = end;
                } else {
                    out.push('[');
                    index += 1;
                }
            }
            '*' => {
                let run = count_run(&chars, index, '*');
                if run >= 2 {
                    index += run;
                } else {
                    if !toggles_emphasis(&chars, index) {
                        out.push('*');
                    }
                    index += 1;
                }
            }
            '_' => {
                let run = count_run(&chars, index, '_');
                if run >= 2 {
                    index += run;
                } else {
                    if is_intra_word(&chars, index) {
                        out.push('_');
                    }
                    index += 1;
                }
            }
            '~' => {
                let run = count_run(&chars, index, '~');
                if run >= 2 {
                    index += run;
                } else {
                    out.push('~');
                    index += 1;
                }
            }
            character => {
                out.push(character);
                index += 1;
            }
        }
    }
    out
}

/// Drops emphasis markers only, for text nested inside a link label.
fn strip_emphasis_markers(text: &str) -> String {
    let chars = text.chars().collect::<Vec<_>>();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '*' => {
                let run = count_run(&chars, index, '*');
                if run >= 2 {
                    index += run;
                } else {
                    if !toggles_emphasis(&chars, index) {
                        out.push('*');
                    }
                    index += 1;
                }
            }
            '_' => {
                let run = count_run(&chars, index, '_');
                if run >= 2 {
                    index += run;
                } else {
                    if is_intra_word(&chars, index) {
                        out.push('_');
                    }
                    index += 1;
                }
            }
            '~' => {
                let run = count_run(&chars, index, '~');
                if run >= 2 {
                    index += run;
                } else {
                    out.push('~');
                    index += 1;
                }
            }
            character => {
                out.push(character);
                index += 1;
            }
        }
    }
    out
}

/// Counts the run of `target` at `start`.
fn count_run(chars: &[char], start: usize, target: char) -> usize {
    chars[start..]
        .iter()
        .take_while(|character| **character == target)
        .count()
}

/// Finds the closing run of backticks that ends an inline code span.
fn find_code_span_end(chars: &[char], start: usize, run: usize) -> Option<usize> {
    let mut index = start;
    while index < chars.len() {
        if chars[index] == '`' {
            let closing = count_run(chars, index, '`');
            if closing == run {
                return Some(index);
            }
            index += closing;
        } else {
            index += 1;
        }
    }
    None
}

/// Strips one padding space from both ends of a code span.
fn strip_code_padding(inner: &str) -> &str {
    if inner.starts_with(' ')
        && inner.ends_with(' ')
        && inner.chars().any(|character| character != ' ')
    {
        &inner[1..inner.len() - 1]
    } else {
        inner
    }
}

/// Returns whether a single emphasis marker at `index` can open or close.
fn toggles_emphasis(chars: &[char], index: usize) -> bool {
    let previous = index
        .checked_sub(1)
        .and_then(|position| chars.get(position));
    let next = chars.get(index + 1);
    next.is_some_and(|character| !character.is_whitespace())
        || previous.is_some_and(|character| !character.is_whitespace())
}

/// Returns whether an underscore at `index` sits inside a word.
fn is_intra_word(chars: &[char], index: usize) -> bool {
    let previous = index
        .checked_sub(1)
        .and_then(|position| chars.get(position));
    let next = chars.get(index + 1);
    previous.is_some_and(|character| character.is_alphanumeric())
        && next.is_some_and(|character| character.is_alphanumeric())
}

/// Parses `[label](target)` starting at the opening bracket.
fn parse_link(chars: &[char], open: usize) -> Option<(String, String, usize)> {
    if chars.get(open) != Some(&'[') {
        return None;
    }
    let close = find_unescaped(chars, open + 1, ']')?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let target_close = find_unescaped(chars, close + 2, ')')?;
    let label = chars[open + 1..close].iter().collect::<String>();
    let raw_target = chars[close + 2..target_close].iter().collect::<String>();
    let target = raw_target
        .split_whitespace()
        .next()?
        .trim_matches(|character| character == '<' || character == '>')
        .to_owned();
    Some((label, target, target_close + 1))
}

/// Finds `target` from `start`, skipping escaped characters.
fn find_unescaped(chars: &[char], start: usize, target: char) -> Option<usize> {
    let mut index = start;
    while index < chars.len() {
        match chars[index] {
            '\\' => index += 2,
            character if character == target => return Some(index),
            _ => index += 1,
        }
    }
    None
}

/// Writes a link as `label (target)`.
fn push_link(out: &mut String, label: &str, target: &str) {
    let label = strip_emphasis_markers(label).trim().to_owned();
    if label.is_empty() || label == target {
        out.push_str(target);
    } else {
        out.push_str(&label);
        out.push_str(" (");
        out.push_str(target);
        out.push(')');
    }
}

/// Joins lines with one newline, collapsing blank-line runs to one blank line.
fn collapse_blank_lines(lines: &[String]) -> String {
    let mut out = String::new();
    let mut blank_run = 0;
    for line in lines {
        let line = line.trim_end();
        if line.is_empty() {
            blank_run += 1;
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if blank_run > 0 {
                out.push('\n');
            }
        }
        out.push_str(line);
        blank_run = 0;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_emphasis_and_code_spans_become_plain_text() {
        assert_eq!(
            markdown_to_plain(
                "# Title\n\nSome **bold**, *italic*, __bold__, _italic_, and `code`."
            ),
            "Title\n\nSome bold, italic, bold, italic, and code."
        );
        assert_eq!(
            markdown_to_plain("## Second\n### Third\n#### Fourth"),
            "Second\nThird\nFourth"
        );
    }

    #[test]
    fn emphasis_inside_words_and_spaced_asterisks_are_preserved() {
        assert_eq!(
            markdown_to_plain("use snake_case_name here"),
            "use snake_case_name here"
        );
        assert_eq!(markdown_to_plain("2 * 3 = 6"), "2 * 3 = 6");
        assert_eq!(markdown_to_plain("a ~~struck~~ word"), "a struck word");
    }

    #[test]
    fn fenced_code_keeps_its_body_and_loses_its_fences() {
        let markdown = "before\n\n```rust\nfn main() {\n    println!(\"**hi**\");\n}\n```\n\nafter";
        assert_eq!(
            markdown_to_plain(markdown),
            "before\n\nfn main() {\n    println!(\"**hi**\");\n}\n\nafter"
        );
    }

    #[test]
    fn tables_and_links_become_readable_text() {
        let markdown = "| Name | Value |\n| --- | ---: |\n| alpha | 1 |\n\nSee [the docs](https://example.com/docs) and ![a chart](https://example.com/c.png).";
        assert_eq!(
            markdown_to_plain(markdown),
            "Name | Value\nalpha | 1\n\nSee the docs (https://example.com/docs) and a chart (https://example.com/c.png)."
        );
    }

    #[test]
    fn split_message_returns_the_text_when_it_fits() {
        assert_eq!(split_message("short", 10), vec!["short".to_owned()]);
        assert!(split_message("", 10).is_empty());
    }

    #[test]
    fn split_message_prefers_blank_lines_and_stays_within_the_limit() {
        let paragraph = ["word"; 10].join(" ");
        let text = format!("{paragraph}\n\n{paragraph}\n\n{paragraph}\n\n{paragraph}");
        let pages = split_message(&text, 120);
        assert_eq!(pages.len(), 2);
        for page in &pages {
            assert!(page.chars().count() <= 120, "{page:?}");
        }
        assert_eq!(pages.join("\n\n"), text);
    }

    #[test]
    fn split_message_falls_back_to_line_boundaries_then_a_hard_cut() {
        let line = "line".repeat(20);
        let text = (0..4).map(|_| line.clone()).collect::<Vec<_>>().join("\n");
        let pages = split_message(&text, 200);
        assert_eq!(pages.len(), 2);
        for page in &pages {
            assert!(page.chars().count() <= 200, "{page:?}");
        }
        let long = "x".repeat(250);
        let pages = split_message(&long, 100);
        assert_eq!(
            pages
                .iter()
                .map(|page| page.chars().count())
                .collect::<Vec<_>>(),
            vec![100, 100, 50]
        );
    }

    #[test]
    fn split_message_keeps_a_fenced_block_whole() {
        let preamble = "intro ".repeat(8);
        let code = format!("```\n{}\n```", "y".repeat(120));
        let text = format!("{preamble}\n{code}\n\ntail");
        let pages = split_message(&text, 160);
        assert!(pages.len() >= 2);
        for page in &pages {
            assert!(page.chars().count() <= 160, "{page:?}");
            let fences = page
                .lines()
                .filter(|line| line.trim_start().starts_with("```"))
                .count();
            assert!(
                fences == 0 || fences == 2,
                "page split a code block: {page:?}"
            );
        }
        assert!(
            pages
                .iter()
                .any(|page| page.contains(&"y".repeat(120)) && page.contains("```"))
        );
    }

    #[test]
    fn paginate_appends_page_footers_only_when_it_splits() {
        assert_eq!(paginate("hello **world**"), vec!["hello world".to_owned()]);

        let long = "word ".repeat(900);
        let pages = paginate(&long);
        assert_eq!(pages.len(), 2);
        for (index, page) in pages.iter().enumerate() {
            assert!(
                page.chars().count() <= MESSAGE_CHAR_LIMIT,
                "page exceeded the limit: {} chars",
                page.chars().count()
            );
            assert!(page.ends_with(&format!(" [{}/2]", index + 1)), "{page:?}");
        }
    }

    #[test]
    fn paginate_of_an_all_markdown_document_has_no_empty_pages() {
        let pages = paginate("# Title\n\n**bold** text");
        assert_eq!(pages, vec!["Title\n\nbold text".to_owned()]);
    }
}
