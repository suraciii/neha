//! Markdown downgrade and message pagination for channels that carry plain
//! text.
//!
//! WeChat and Telegram render plain text, so a Markdown reply is downgraded
//! before it is sent: headings lose their hashes, emphasis loses its markers,
//! fenced code keeps its body and indentation but loses its fences, links keep
//! their label and URL, and Markdown tables become compact bullet rows (`- Key:
//! Value` for 2-column tables, `- First — Header: Value; ...` for wider
//! tables). The result is then split on paragraph, code-block, or line
//! boundaries so one `sendmessage` request never exceeds the channel's
//! character limit.

/// The largest number of Unicode characters one outbound message may carry.
pub const MESSAGE_CHAR_LIMIT: usize = 3500;

/// Converts Markdown to the plain text a WeChat message displays.
///
/// Blank-line runs collapse to one blank line, leading and trailing blank
/// lines are dropped, and every result line loses trailing whitespace.
pub fn markdown_to_plain(markdown: &str) -> String {
    collapse_blank_lines(&plain_lines(markdown, false))
}

/// Returns the downgraded lines, optionally keeping code-fence marker lines.
fn plain_lines(markdown: &str, keep_fences: bool) -> Vec<String> {
    let raw_lines: Vec<&str> = markdown.lines().collect();
    let mut lines: Vec<String> = Vec::new();
    let mut fence: Option<&'static str> = None;
    let mut index = 0;
    while index < raw_lines.len() {
        let raw_line = raw_lines[index];
        let trimmed = raw_line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
                if keep_fences {
                    lines.push(marker.to_owned());
                }
            } else {
                // Code keeps its body and indentation verbatim.
                lines.push(raw_line.trim_end().to_owned());
            }
            index += 1;
            continue;
        }
        if let Some(marker) = opening_fence(trimmed) {
            fence = Some(marker);
            if keep_fences {
                lines.push(marker.to_owned());
            }
            index += 1;
            continue;
        }
        // Detect a structured Markdown table: header row followed by a `---`
        // separator row, then zero or more data rows.
        let header_trimmed = strip_blockquote(trimmed);
        if !is_table_separator(header_trimmed)
            && let Some(headers) = table_cells(header_trimmed)
            && index + 1 < raw_lines.len()
            && is_table_separator(strip_blockquote(raw_lines[index + 1].trim_start()))
        {
            let clean_headers: Vec<String> = headers
                .into_iter()
                .map(|cell| strip_inline(cell).trim().to_owned())
                .collect();
            index += 2;
            let mut emitted_body = false;
            while index < raw_lines.len() {
                let row_trimmed = strip_blockquote(raw_lines[index].trim_start());
                if is_table_separator(row_trimmed) {
                    index += 1;
                    continue;
                }
                let Some(cells) = table_cells(row_trimmed) else {
                    break;
                };
                let clean_cells: Vec<String> = cells
                    .into_iter()
                    .map(|cell| strip_inline(cell).trim().to_owned())
                    .collect();
                if let Some(formatted) = format_table_row(&clean_headers, &clean_cells) {
                    lines.push(formatted);
                    emitted_body = true;
                }
                index += 1;
            }
            if !emitted_body {
                let fallback = clean_headers
                    .into_iter()
                    .filter(|cell| !cell.is_empty())
                    .collect::<Vec<_>>()
                    .join(" | ");
                if !fallback.is_empty() {
                    lines.push(fallback);
                }
            }
            continue;
        }
        if is_table_separator(raw_line) || is_horizontal_rule(trimmed) {
            index += 1;
            continue;
        }
        let mut content = strip_blockquote(trimmed);
        if let Some(heading) = strip_heading(content) {
            content = heading;
        }
        if let Some(row) = table_row(content) {
            lines.push(strip_inline(&row).trim_end().to_owned());
            index += 1;
            continue;
        }
        lines.push(strip_inline(content).trim_end().to_owned());
        index += 1;
    }
    lines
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
    let mut fence = None;
    while rest.chars().count() > limit {
        let cut = split_point(rest, limit, fence);
        let (left, right) = rest.split_at(cut);
        fence = fence_after(left, fence);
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
    // Keep the code-fence boundaries as marker lines while splitting: they are
    // not part of the plain text, but they tell the splitter where a code
    // block starts and ends so a page break never falls inside one.
    let protected = collapse_blank_lines(&plain_lines(markdown, true));
    if protected.is_empty() {
        return Vec::new();
    }
    let mut limit = MESSAGE_CHAR_LIMIT;
    let mut pages = paginate_pages(&protected, limit);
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
        pages = paginate_pages(&protected, limit);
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

/// Splits downgraded text and strips the code-fence marker lines from each page.
fn paginate_pages(text: &str, limit: usize) -> Vec<String> {
    let mut fence = None;
    split_message(text, limit)
        .into_iter()
        .filter_map(|page| {
            let page = strip_fence_lines(&page, &mut fence);
            (!page.trim().is_empty()).then_some(page)
        })
        .collect()
}

/// Strips one page's fence marker lines, carrying the open-block state across
/// page boundaries because a code block longer than the limit spans pages.
fn strip_fence_lines(page: &str, fence: &mut Option<&'static str>) -> String {
    let mut kept = Vec::new();
    for line in page.lines() {
        let trimmed = line.trim_start();
        match *fence {
            Some(marker) => {
                if trimmed.starts_with(marker) {
                    *fence = None;
                } else {
                    kept.push(line);
                }
            }
            None => match opening_fence(trimmed) {
                Some(marker) => *fence = Some(marker),
                None => kept.push(line),
            },
        }
    }
    kept.join("\n")
}

/// Returns the byte offset just past the first `limit` characters.
fn char_prefix_end(text: &str, limit: usize) -> usize {
    text.char_indices()
        .nth(limit)
        .map_or(text.len(), |(index, _)| index)
}

/// Chooses the byte offset at which one page ends.
fn split_point(text: &str, limit: usize, opening: Option<&'static str>) -> usize {
    let prefix_end = char_prefix_end(text, limit);
    let mut in_code = opening.is_some();
    let mut fence = opening;
    let mut blank_cut = 0;
    let mut fence_cut = 0;
    let mut newline_cut = 0;
    let mut code_line_cut = 0;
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
            } else if end <= prefix_end && !trimmed.is_empty() {
                // A block longer than one page still splits on its own line
                // boundaries rather than in the middle of a word.
                code_line_cut = end;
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
    } else if code_line_cut > 0 {
        code_line_cut
    } else {
        prefix_end
    }
}

/// Returns the fence state at the end of `text`.
fn fence_after(text: &str, opening: Option<&'static str>) -> Option<&'static str> {
    let mut fence = opening;
    for line in text.lines() {
        let trimmed = line.trim_start();
        match fence {
            Some(marker) if trimmed.starts_with(marker) => fence = None,
            None => {
                if let Some(marker) = opening_fence(trimmed) {
                    fence = Some(marker);
                }
            }
            Some(_) => {}
        }
    }
    fence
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

/// Splits one outer-pipe Markdown table row into trimmed cells.
///
/// Strips at most one outer pipe per side (preserving adjacent empty cells
/// like `|| b | c |`) and splits only on unescaped `|` outside matched inline
/// code spans so `\|` and `` `a | b` `` stay inside their cell.
fn table_cells(trimmed: &str) -> Option<Vec<&str>> {
    let trimmed = trimmed.trim();
    if !trimmed.starts_with('|') {
        return None;
    }
    let pipes = unescaped_pipe_offsets(trimmed);
    if pipes.len() < 2 {
        return None;
    }
    // Strip at most one leading `|` and one trailing unescaped `|`.
    let start = 1;
    let has_closing_pipe = pipes.last().copied() == Some(trimmed.len() - 1);
    let end = if has_closing_pipe {
        trimmed.len() - 1
    } else {
        trimmed.len()
    };
    let inner_pipes = pipes
        .into_iter()
        .filter(|&offset| offset >= start && offset < end);
    let mut cells = Vec::new();
    let mut cell_start = start;
    for offset in inner_pipes {
        cells.push(trimmed[cell_start..offset].trim());
        cell_start = offset + 1;
    }
    cells.push(trimmed[cell_start..end].trim());
    Some(cells)
}

/// Returns the byte offsets of every unescaped `|` outside matched inline code
/// spans in `line`.
fn unescaped_pipe_offsets(line: &str) -> Vec<usize> {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let plain_chars: Vec<char> = chars.iter().map(|(_, ch)| *ch).collect();
    let mut offsets = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let (byte_offset, ch) = chars[index];
        if ch == '\\' && index + 1 < chars.len() {
            index += 2;
            continue;
        }
        if ch == '`' {
            let run = count_run(&plain_chars, index, '`');
            if let Some(close) = find_code_span_end(&plain_chars, index + run, run) {
                index = close + run;
                continue;
            }
            index += run;
            continue;
        }
        if ch == '|' {
            offsets.push(byte_offset);
        }
        index += 1;
    }
    offsets
}

/// Formats one body row of a headed Markdown table into a readable plain-text
/// bullet so narrow messaging screens never wrap wide pipe-delimited rows.
fn format_table_row(headers: &[String], cells: &[String]) -> Option<String> {
    if cells.iter().all(|cell| cell.is_empty()) {
        return None;
    }
    if headers.len() == 2 && cells.len() == 2 {
        return match (cells[0].is_empty(), cells[1].is_empty()) {
            (false, false) => Some(format!("- {}: {}", cells[0], cells[1])),
            (false, true) => Some(format!("- {}", cells[0])),
            (true, false) => Some(format!("- {}", cells[1])),
            (true, true) => None,
        };
    }
    if headers.len() >= 3 && cells.len() >= 2 {
        let mut pairs = Vec::new();
        for (column, value) in cells.iter().enumerate().skip(1) {
            if value.is_empty() {
                continue;
            }
            match headers.get(column).map(String::as_str) {
                Some(header) if !header.is_empty() => pairs.push(format!("{header}: {value}")),
                _ => pairs.push(value.clone()),
            }
        }
        let lead = cells[0].as_str();
        return match (lead.is_empty(), pairs.is_empty()) {
            (false, false) => Some(format!("- {lead} — {}", pairs.join("; "))),
            (false, true) => Some(format!("- {lead}")),
            (true, false) => Some(format!("- {}", pairs.join("; "))),
            (true, true) => None,
        };
    }
    let joined = cells
        .iter()
        .filter(|cell| !cell.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ");
    (!joined.is_empty()).then(|| format!("- {joined}"))
}

/// Converts one standalone outer-pipe table row into its plain-text form.
fn table_row(trimmed: &str) -> Option<String> {
    table_cells(trimmed).map(|cells| cells.join(" | "))
}

/// Drops Markdown inline markers, keeping code spans and link targets.
fn strip_inline(text: &str) -> String {
    strip_markers(&text.chars().collect::<Vec<_>>(), true)
}

/// Drops emphasis markers only, for text nested inside a link label.
fn strip_emphasis_markers(text: &str) -> String {
    strip_markers(&text.chars().collect::<Vec<_>>(), false)
}

/// Drops the inline syntax `text` carries, recursing into emphasis pairs.
///
/// `links` also enables code spans, images, and links; a link label passes
/// `false` and loses only its emphasis markers.
fn strip_markers(chars: &[char], links: bool) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if escape_target(chars, index).is_some() => {
                out.push(chars[index + 1]);
                index += 2;
            }
            '`' if links => {
                let run = count_run(chars, index, '`');
                if let Some(end) = find_code_span_end(chars, index + run, run) {
                    let inner = chars[index + run..end].iter().collect::<String>();
                    out.push_str(strip_code_padding(&inner));
                    index = end + run;
                } else {
                    out.extend(chars[index..index + run].iter());
                    index += run;
                }
            }
            '!' if links && chars.get(index + 1) == Some(&'[') => {
                if let Some((label, url, end)) = parse_link(chars, index + 1) {
                    push_link(&mut out, &label, &url);
                    index = end;
                } else {
                    out.push('!');
                    index += 1;
                }
            }
            '[' if links => {
                if let Some((label, url, end)) = parse_link(chars, index) {
                    push_link(&mut out, &label, &url);
                    index = end;
                } else {
                    out.push('[');
                    index += 1;
                }
            }
            marker @ ('*' | '_' | '~') => {
                let run = count_run(chars, index, marker);
                match emphasis_close(chars, index, marker, run) {
                    Some(close) if !is_code_identifier(chars, index, marker, run, close) => {
                        out.push_str(&strip_markers(&chars[index + run..close], links));
                        index = close + run;
                    }
                    _ => {
                        out.extend(chars[index..index + run].iter());
                        index += run;
                    }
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

/// Returns the escaped character when `index` starts a Markdown escape.
fn escape_target(chars: &[char], index: usize) -> Option<char> {
    let next = chars.get(index + 1)?;
    next.is_ascii_punctuation().then_some(*next)
}

/// Finds the closing run of a Markdown emphasis pair.
///
/// A run opens only at a word boundary and closes only at one; this keeps
/// identifiers (`foo_bar`), globs (`*.rs`), and arithmetic (`5*10`) literal
/// instead of swallowing their markers.
fn emphasis_close(chars: &[char], open: usize, marker: char, run: usize) -> Option<usize> {
    if run == 0 || open + run >= chars.len() {
        return None;
    }
    if marker == '~' && run < 2 {
        return None;
    }
    if chars[open + run].is_whitespace() {
        return None;
    }
    if open > 0 && is_ascii_word(chars[open - 1]) {
        return None;
    }
    let mut index = open + run;
    while index < chars.len() {
        if chars[index] == '\\' && escape_target(chars, index).is_some() {
            index += 2;
            continue;
        }
        if chars[index] == marker {
            let close_run = count_run(chars, index, marker);
            let after = chars.get(index + close_run);
            if close_run == run
                && !chars[index - 1].is_whitespace()
                && !after.is_some_and(|character| is_ascii_word(*character))
            {
                return Some(index);
            }
            index += close_run;
        } else {
            index += 1;
        }
    }
    None
}

/// Returns whether an underscore pair spells a code identifier, not emphasis.
///
/// A dunder name such as `__init__` is a literal token in prose; stripping its
/// underscores would corrupt it. `__bold__` still loses its markers.
fn is_code_identifier(chars: &[char], open: usize, marker: char, run: usize, close: usize) -> bool {
    if marker != '_' || run < 2 {
        return false;
    }
    let name = &chars[open + run..close];
    if name.is_empty()
        || !name
            .iter()
            .all(|character| character.is_ascii_alphanumeric() || *character == '_')
    {
        return false;
    }
    let name = name.iter().collect::<String>();
    name.contains('_') || is_dunder_name(&name)
}

/// Returns whether `name` is a common double-underscore code identifier.
fn is_dunder_name(name: &str) -> bool {
    matches!(
        name,
        "init"
            | "main"
            | "name"
            | "file"
            | "class"
            | "dict"
            | "str"
            | "repr"
            | "doc"
            | "all"
            | "slots"
            | "module"
            | "new"
            | "del"
            | "call"
            | "iter"
            | "next"
            | "enter"
            | "exit"
            | "eq"
            | "hash"
            | "bool"
            | "len"
            | "getitem"
            | "setitem"
            | "post_init"
            | "init_subclass"
    )
}

/// Returns whether a character belongs to an ASCII identifier word.
fn is_ascii_word(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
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
            '\\' if escape_target(chars, index).is_some() => index += 2,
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
        let markdown = "| Name | Value |\n| --- | ---: |\n| alpha | 1 |\n| **beta** | `2` |\n\nSee [the docs](https://example.com/docs) and ![a chart](https://example.com/c.png).";
        assert_eq!(
            markdown_to_plain(markdown),
            "- alpha: 1\n- beta: 2\n\nSee the docs (https://example.com/docs) and a chart (https://example.com/c.png)."
        );

        let multi_col = "| Model | Price | Speed |\n| --- | --- | --- |\n| DeepSeek | ¥2/M | Fast |\n| GPT-5 | $5/M |  |\n";
        assert_eq!(
            markdown_to_plain(multi_col),
            "- DeepSeek — Price: ¥2/M; Speed: Fast\n- GPT-5 — Price: $5/M"
        );
    }

    #[test]
    fn table_edge_cases_keep_columns_aligned_and_preserve_fences() {
        // Adjacent leading/trailing empty cells preserve column alignment.
        let adjacent_empty =
            "| Model | Price | Speed |\n| --- | --- | --- |\n|| $5/M | Fast |\n|  |  |  |\n";
        assert_eq!(
            markdown_to_plain(adjacent_empty),
            "- Price: $5/M; Speed: Fast"
        );
        let trailing_empty_2col = "| Key | Val |\n| --- | --- |\n| alpha ||\n| beta | 2 |   \n";
        assert_eq!(markdown_to_plain(trailing_empty_2col), "- alpha\n- beta: 2");

        // Escaped pipes and pipes inside inline code stay within their cell.
        let escaped_and_code =
            "| Expr | Meaning | Note |\n| --- | --- | --- |\n| a \\| b | OR | `x | y` |\n";
        assert_eq!(
            markdown_to_plain(escaped_and_code),
            "- a | b — Meaning: OR; Note: x | y"
        );

        // 1-column table, header-only fallback, and consecutive separators.
        assert_eq!(markdown_to_plain("| Item |\n| --- |\n| one |\n"), "- one");
        assert_eq!(
            markdown_to_plain("| Col A | Col B |\n| --- | --- |\n"),
            "Col A | Col B"
        );
        assert_eq!(
            markdown_to_plain("| --- | --- |\n| --- | --- |\n| a | b |\n"),
            "a | b"
        );

        // Blockquoted table, fenced table (verbatim), and standalone pipe row.
        assert_eq!(
            markdown_to_plain("> | Key | Val |\n> | --- | --- |\n> | k | v |\n"),
            "- k: v"
        );
        assert_eq!(
            markdown_to_plain("```\n| a | b |\n| --- | --- |\n```"),
            "| a | b |\n| --- | --- |"
        );
        assert_eq!(markdown_to_plain("| solo | row |"), "solo | row");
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

    #[test]
    fn identifiers_globs_and_windows_paths_stay_literal() {
        assert_eq!(
            markdown_to_plain("call __init__ and __main__ then foo__bar and _unused"),
            "call __init__ and __main__ then foo__bar and _unused"
        );
        assert_eq!(
            markdown_to_plain("match *.rs, *.toml and 5*10 = 50"),
            "match *.rs, *.toml and 5*10 = 50"
        );
        assert_eq!(
            markdown_to_plain(r"open C:\Users\new\file.txt"),
            r"open C:\Users\new\file.txt"
        );
        assert_eq!(
            markdown_to_plain("**bold**, __strong__, *italic*, _slanted_, ~~struck~~"),
            "bold, strong, italic, slanted, struck"
        );
        // Only a backslash before Markdown punctuation is an escape.
        assert_eq!(markdown_to_plain(r"\*literal\*"), "*literal*");
    }

    #[test]
    fn multibyte_text_survives_downgrade_and_pagination() {
        assert_eq!(
            markdown_to_plain("# 标题\n\n**中文** 与 😀 _斜体_"),
            "标题\n\n中文 与 😀 斜体"
        );
        let text = "中😀".repeat(200);
        let pages = split_message(&text, 250);
        assert!(pages.len() > 1);
        for page in &pages {
            assert!(page.chars().count() <= 250, "{page:?}");
        }
        assert_eq!(pages.join(""), text);
    }

    #[test]
    fn split_message_splits_an_oversized_code_block_on_line_boundaries() {
        let code = (0..20)
            .map(|index| format!("let value_{index} = \"{}\";", "z".repeat(40)))
            .collect::<Vec<_>>();
        let text = format!("```\n{}\n```", code.join("\n"));
        let pages = split_message(&text, 220);
        assert!(pages.len() >= 2);
        for page in &pages {
            assert!(page.chars().count() <= 220, "{page:?}");
            for line in page.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed == "```" {
                    continue;
                }
                assert!(
                    code.iter().any(|code_line| code_line == trimmed),
                    "split a code line: {line:?}"
                );
            }
        }
    }

    #[test]
    fn paginate_coordinates_fences_with_the_downgrade() {
        let code = (0..100)
            .map(|index| format!("let value_{index} = \"{}\";", "y".repeat(48)))
            .collect::<Vec<_>>();
        let markdown = format!("intro\n\n```rust\n{}\n```\n\noutro", code.join("\n"));
        let pages = paginate(&markdown);
        assert!(pages.len() >= 2);
        let plain = markdown_to_plain(&markdown);
        let plain_lines = plain.lines().collect::<Vec<_>>();
        for page in &pages {
            assert!(page.chars().count() <= MESSAGE_CHAR_LIMIT);
            let content = without_footer(page);
            assert!(!content.contains("```"), "{content:?}");
            for line in content.lines().filter(|line| !line.is_empty()) {
                assert!(
                    plain_lines.contains(&line),
                    "paginate cut a line in half: {line:?}"
                );
            }
        }
    }

    /// Removes the ` [i/N]` footer `paginate` appends to a page.
    fn without_footer(page: &str) -> &str {
        let Some((content, footer)) = page.rsplit_once(" [") else {
            return page;
        };
        let Some(inner) = footer.strip_suffix(']') else {
            return page;
        };
        let mut parts = inner.split('/');
        let index = parts.next().unwrap_or_default();
        let total = parts.next().unwrap_or_default();
        if parts.next().is_none()
            && !index.is_empty()
            && !total.is_empty()
            && index.chars().all(|character| character.is_ascii_digit())
            && total.chars().all(|character| character.is_ascii_digit())
        {
            content
        } else {
            page
        }
    }
}
