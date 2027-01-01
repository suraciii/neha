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

use std::collections::HashSet;

use neha::entity_ref::{
    EntityRefKind, MAX_BARE_ENTITY_REFS_PER_MESSAGE, extract_bare_uuidv7s,
    extract_inline_entity_uris, parse_entity_uri, strip_bare_entity_uris,
};
use neha::id::Id;
use neha::surface::MAX_ENTITY_RESOLVE_ITEMS;

/// The largest number of Unicode characters one outbound message may carry.
pub const MESSAGE_CHAR_LIMIT: usize = 3500;

/// Resolves live display titles for internal entity references in plain text.
///
/// Explicit `neha:<kind>/<id>` links never expose their URI: [`Self::entity`]
/// wins (D1=A), then a readable written label, and finally the kind's fallback
/// word. A bare canonical UUIDv7 in prose is replaced only when
/// [`Self::bare`] returns a title; unresolved, external, and unauthorized bare
/// IDs stay verbatim.
pub trait EntityRefTitles {
    /// Returns the live title for an explicit `neha:<kind>/<id>` reference.
    fn entity(&self, kind: EntityRefKind, id: Id) -> Option<String>;

    /// Returns the display title for a bare canonical UUIDv7 in prose.
    fn bare(&self, id: Id) -> Option<String>;

    /// Returns the fallback word for one kind when no live title is available.
    fn fallback_label(&self, kind: EntityRefKind) -> String {
        kind.default_label().to_owned()
    }
}

/// The no-op title resolver used by [`markdown_to_plain`] and [`paginate`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NoEntityRefTitles;

impl EntityRefTitles for NoEntityRefTitles {
    fn entity(&self, _kind: EntityRefKind, _id: Id) -> Option<String> {
        None
    }

    fn bare(&self, _id: Id) -> Option<String> {
        None
    }
}

/// The internal entity references one Markdown message carries, deduplicated
/// in first-seen order and excluding code spans and fenced code blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntityRefTokens {
    /// Explicit `neha:<kind>/<id>` link targets.
    pub explicit: Vec<(EntityRefKind, Id)>,
    /// Bare canonical UUIDv7 tokens in prose.
    pub bare: Vec<Id>,
}

impl EntityRefTokens {
    /// Returns whether the message names no entity references.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.explicit.is_empty() && self.bare.is_empty()
    }
}

/// Converts Markdown to the plain text a WeChat message displays.
///
/// Blank-line runs collapse to one blank line, leading and trailing blank
/// lines are dropped, and every result line loses trailing whitespace.
pub fn markdown_to_plain(markdown: &str) -> String {
    markdown_to_plain_with_titles(markdown, &NoEntityRefTitles)
}

/// Converts Markdown to plain text while resolving internal entity titles.
pub fn markdown_to_plain_with_titles(markdown: &str, titles: &dyn EntityRefTitles) -> String {
    collapse_blank_lines(&plain_lines(markdown, false, titles))
}

/// Collects the internal entity references one Markdown message carries.
///
/// Only prose outside code spans and fenced code blocks contributes, matching
/// the downgrade rules of [`markdown_to_plain_with_titles`].
#[must_use]
pub fn collect_entity_ref_tokens(markdown: &str) -> EntityRefTokens {
    let mut tokens = EntityRefTokens::default();
    let mut fence: Option<&'static str> = None;
    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
            }
            continue;
        }
        if let Some(marker) = opening_fence(trimmed) {
            fence = Some(marker);
            continue;
        }
        collect_line_entity_refs(raw_line, &mut tokens);
    }
    tokens
}

fn collect_line_entity_refs(line: &str, tokens: &mut EntityRefTokens) {
    let chars: Vec<char> = line.chars().collect();
    let mut prose = String::new();
    let mut index = 0;
    let mut link_scan = LinkScanState::default();
    let mut unmatched_code_runs = HashSet::<usize>::new();
    while index < chars.len() {
        match chars[index] {
            '`' => {
                let run = count_run(&chars, index, '`');
                if !unmatched_code_runs.contains(&run)
                    && let Some(end) = find_code_span_end(&chars, index + run, run)
                {
                    prose.push(' ');
                    index = end + run;
                } else {
                    unmatched_code_runs.insert(run);
                    prose.extend(chars[index..index + run].iter());
                    index += run;
                }
            }
            '\\' if escape_target(&chars, index).is_some() => {
                prose.push(chars[index + 1]);
                index += 2;
            }
            '!' if chars.get(index + 1) == Some(&'[') => {
                if let Some((label, target, end)) = parse_link(&chars, index + 1, &mut link_scan) {
                    collect_link_entity_refs(&label, &target, tokens, &mut prose);
                    index = end;
                } else {
                    prose.push('!');
                    index += 1;
                }
            }
            '[' => {
                if let Some((label, target, end)) = parse_link(&chars, index, &mut link_scan) {
                    collect_link_entity_refs(&label, &target, tokens, &mut prose);
                    index = end;
                } else {
                    prose.push('[');
                    index += 1;
                }
            }
            character => {
                prose.push(character);
                index += 1;
            }
        }
    }
    if tokens.explicit.len() < MAX_ENTITY_RESOLVE_ITEMS {
        for (kind, id) in extract_inline_entity_uris(&prose, MAX_ENTITY_RESOLVE_ITEMS) {
            if tokens.explicit.len() >= MAX_ENTITY_RESOLVE_ITEMS {
                break;
            }
            if !tokens.explicit.contains(&(kind, id)) {
                tokens.explicit.push((kind, id));
            }
        }
    }
    // A bare entity URI is already collected as an explicit reference; its
    // embedded UUID must not also become a bare UUID candidate.
    let prose = if prose.contains("neha:") {
        strip_bare_entity_uris(&prose).unwrap_or(prose)
    } else {
        prose
    };
    for id in extract_bare_uuidv7s(&prose, MAX_BARE_ENTITY_REFS_PER_MESSAGE) {
        if tokens.bare.len() >= MAX_BARE_ENTITY_REFS_PER_MESSAGE {
            break;
        }
        if !tokens.bare.contains(&id) {
            tokens.bare.push(id);
        }
    }
}

fn collect_link_entity_refs(
    label: &str,
    target: &str,
    tokens: &mut EntityRefTokens,
    prose: &mut String,
) {
    if let Some((kind, id)) = parse_entity_uri(target) {
        if tokens.explicit.len() < MAX_ENTITY_RESOLVE_ITEMS
            && !tokens.explicit.contains(&(kind, id))
        {
            tokens.explicit.push((kind, id));
        }
        // The written label is not scanned as prose for an entity link; a
        // separator keeps surrounding prose boundaries intact.
        prose.push(' ');
        return;
    }
    // External and refused links keep their target out of the prose scan;
    // the readable label is prose and may carry a bare entity identifier.
    let stripped = strip_emphasis_markers(label);
    prose.push_str(&stripped);
    prose.push(' ');
}

/// Returns the downgraded lines, optionally keeping code-fence marker lines.
fn plain_lines(markdown: &str, keep_fences: bool, titles: &dyn EntityRefTitles) -> Vec<String> {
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
                .map(|cell| strip_inline(cell, titles).trim().to_owned())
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
                    .map(|cell| strip_inline(cell, titles).trim().to_owned())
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
            lines.push(strip_inline(&row, titles).trim_end().to_owned());
            index += 1;
            continue;
        }
        lines.push(strip_inline(content, titles).trim_end().to_owned());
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
    paginate_with_titles(markdown, &NoEntityRefTitles)
}

/// Downgrades `markdown` with live entity titles and pages it for one channel
/// reply, using the same paging rules as [`paginate`].
pub fn paginate_with_titles(markdown: &str, titles: &dyn EntityRefTitles) -> Vec<String> {
    // Keep the code-fence boundaries as marker lines while splitting: they are
    // not part of the plain text, but they tell the splitter where a code
    // block starts and ends so a page break never falls inside one.
    let protected = collapse_blank_lines(&plain_lines(markdown, true, titles));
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
    let mut unmatched_code_runs = HashSet::<usize>::new();
    while index < chars.len() {
        let (byte_offset, ch) = chars[index];
        if ch == '\\' && index + 1 < chars.len() {
            index += 2;
            continue;
        }
        if ch == '`' {
            let run = count_run(&plain_chars, index, '`');
            if !unmatched_code_runs.contains(&run)
                && let Some(close) = find_code_span_end(&plain_chars, index + run, run)
            {
                index = close + run;
                continue;
            }
            unmatched_code_runs.insert(run);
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
fn strip_inline(text: &str, titles: &dyn EntityRefTitles) -> String {
    strip_markers(&text.chars().collect::<Vec<_>>(), true, titles, true)
}

/// Drops emphasis markers only, keeping bare entity references verbatim so a
/// caller can collect or resolve them itself.
fn strip_emphasis_markers(text: &str) -> String {
    strip_markers(
        &text.chars().collect::<Vec<_>>(),
        false,
        &NoEntityRefTitles,
        false,
    )
}

/// Drops the inline syntax `text` carries, recursing into emphasis pairs.
///
/// `links` also enables code spans, images, and links; a link label passes
/// `false` and loses only its emphasis markers. `resolve_refs` resolves bare
/// entity URIs and bare UUIDv7s through `titles`; token collection turns it
/// off to keep the prose verbatim.
fn strip_markers(
    chars: &[char],
    links: bool,
    titles: &dyn EntityRefTitles,
    resolve_refs: bool,
) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut text = String::new();
    let mut index = 0;
    let mut link_scan = LinkScanState::default();
    let mut unmatched_code_runs = HashSet::<usize>::new();
    let mut unmatched_emphasis = HashSet::<(char, usize)>::new();
    while index < chars.len() {
        match chars[index] {
            '\\' if escape_target(chars, index).is_some() => {
                text.push(chars[index + 1]);
                index += 2;
            }
            '`' if links => {
                let run = count_run(chars, index, '`');
                if !unmatched_code_runs.contains(&run)
                    && let Some(end) = find_code_span_end(chars, index + run, run)
                {
                    flush_plain_text(&mut out, &mut text, titles, resolve_refs);
                    let inner = chars[index + run..end].iter().collect::<String>();
                    out.push_str(strip_code_padding(&inner));
                    index = end + run;
                } else {
                    unmatched_code_runs.insert(run);
                    text.extend(chars[index..index + run].iter());
                    index += run;
                }
            }
            '!' if links && chars.get(index + 1) == Some(&'[') => {
                if let Some((label, url, end)) = parse_link(chars, index + 1, &mut link_scan) {
                    flush_plain_text(&mut out, &mut text, titles, resolve_refs);
                    push_link(&mut out, &label, &url, titles);
                    index = end;
                } else {
                    text.push('!');
                    index += 1;
                }
            }
            '[' if links => {
                if let Some((label, url, end)) = parse_link(chars, index, &mut link_scan) {
                    flush_plain_text(&mut out, &mut text, titles, resolve_refs);
                    push_link(&mut out, &label, &url, titles);
                    index = end;
                } else {
                    text.push('[');
                    index += 1;
                }
            }
            marker @ ('*' | '_' | '~') => {
                let run = count_run(chars, index, marker);
                match emphasis_close(chars, index, marker, run, &mut unmatched_emphasis) {
                    Some(close) if !is_code_identifier(chars, index, marker, run, close) => {
                        flush_plain_text(&mut out, &mut text, titles, resolve_refs);
                        out.push_str(&strip_markers(
                            &chars[index + run..close],
                            links,
                            titles,
                            resolve_refs,
                        ));
                        index = close + run;
                    }
                    _ => {
                        text.extend(chars[index..index + run].iter());
                        index += run;
                    }
                }
            }
            character => {
                text.push(character);
                index += 1;
            }
        }
    }
    flush_plain_text(&mut out, &mut text, titles, resolve_refs);
    out
}

/// Flushes one prose fragment, resolving bare entity URIs and bare UUIDv7
/// tokens through `titles`.
fn flush_plain_text(
    out: &mut String,
    text: &mut String,
    titles: &dyn EntityRefTitles,
    resolve_refs: bool,
) {
    if text.is_empty() {
        return;
    }
    if resolve_refs {
        let resolved = replace_bare_entity_uris(text, titles);
        out.push_str(&replace_bare_uuidv7s(&resolved, titles));
    } else {
        out.push_str(text);
    }
    text.clear();
}

/// Replaces bare `neha:<kind>/<id>` URIs in `text` with their resolved
/// display label.
///
/// A live title wins; a missing title falls back to the localized kind word,
/// so the internal URI never leaks. A URI embedded in a longer identifier
/// stays untouched.
fn replace_bare_entity_uris(text: &str, titles: &dyn EntityRefTitles) -> String {
    if !text.contains("neha:") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        if let Some((kind, id, end, uri)) = bare_entity_uri_at(text, index) {
            out.push_str(&entity_link_label("", kind, id, uri, titles));
            index = end;
            continue;
        }
        let Some(character) = text[index..].chars().next() else {
            break;
        };
        out.push(character);
        index += character.len_utf8();
    }
    out
}

/// Parses one bare `neha:<kind>/<uuidv7>` starting exactly at `start`.
///
/// Returns the parsed kind and id, the byte offset just past the URI, and the
/// URI slice. A preceding identifier character or a trailing identifier,
/// path, query, or fragment character keeps an embedded token from matching.
fn bare_entity_uri_at(text: &str, start: usize) -> Option<(EntityRefKind, Id, usize, &str)> {
    let after_scheme = text.get(start..)?.strip_prefix("neha:")?;
    if start > 0 {
        let previous = text[..start].chars().next_back()?;
        if previous.is_ascii_alphanumeric() || previous == '_' {
            return None;
        }
    }
    // Kinds are at most six bytes ("thread"); bound the slash search so a
    // pathological line of `neha:` prefixes stays linear.
    let slash = after_scheme
        .as_bytes()
        .iter()
        .take(7)
        .position(|byte| *byte == b'/')?;
    let id_end = start.checked_add("neha:".len() + slash + 1 + 36)?;
    let uri = text.get(start..id_end)?;
    let after = text[id_end..].chars().next();
    if after.is_some_and(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '/' | '?' | '#')
    }) {
        return None;
    }
    let (kind, id) = parse_entity_uri(uri)?;
    Some((kind, id, id_end, uri))
}

/// Replaces bare canonical UUIDv7 tokens in `text` with resolved titles.
///
/// Without a resolved title the token is kept as written. Adjacent hex
/// digits or hyphens keep a token inside a longer identifier from matching.
fn replace_bare_uuidv7s(text: &str, titles: &dyn EntityRefTitles) -> String {
    if extract_bare_uuidv7s(text, 1).is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let end = index + 36;
        if end <= bytes.len()
            && text.is_char_boundary(index)
            && text.is_char_boundary(end)
            && !(index > 0 && is_identifier_byte(bytes[index - 1]))
            && !(end < bytes.len() && is_identifier_byte(bytes[end]))
            && let Ok(id) = text[index..end].parse::<Id>()
        {
            let replacement = if preceded_by_entity_uri_prefix(text, index) {
                None
            } else {
                titles.bare(id).filter(|title| !title.trim().is_empty())
            };
            match replacement {
                Some(replacement) => out.push_str(replacement.trim()),
                None => out.push_str(&text[index..end]),
            }
            index = end;
            continue;
        }
        let Some(character) = text[index..].chars().next() else {
            break;
        };
        out.push(character);
        index += character.len_utf8();
    }
    out
}

/// Returns whether the UUID at `start` belongs to a `neha:<kind>/` token,
/// valid or embedded, so bare UUID replacement never splits it from its
/// prefix.
fn preceded_by_entity_uri_prefix(text: &str, start: usize) -> bool {
    let Some(before) = text
        .get(..start)
        .and_then(|before| before.strip_suffix('/'))
    else {
        return false;
    };
    let bytes = before.as_bytes();
    let window_start = bytes.len().saturating_sub("neha:".len() + 6);
    let Some(offset) = bytes[window_start..]
        .windows("neha:".len())
        .rposition(|window| window == b"neha:".as_slice())
    else {
        return false;
    };
    let kind_start = window_start + offset + "neha:".len();
    let Ok(kind) = std::str::from_utf8(&bytes[kind_start..]) else {
        return false;
    };
    EntityRefKind::parse(kind).is_some()
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_hexdigit() || byte == b'-'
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
fn emphasis_close(
    chars: &[char],
    open: usize,
    marker: char,
    run: usize,
    unmatched: &mut HashSet<(char, usize)>,
) -> Option<usize> {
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
    if unmatched.contains(&(marker, run)) {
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
    unmatched.insert((marker, run));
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

#[derive(Default)]
struct LinkScanState {
    skip_brackets_until: usize,
    next_paren: Option<usize>,
}

/// Parses `[label](target)` starting at the opening bracket.
fn parse_link(
    chars: &[char],
    open: usize,
    state: &mut LinkScanState,
) -> Option<(String, String, usize)> {
    if open < state.skip_brackets_until || chars.get(open) != Some(&'[') {
        return None;
    }
    let Some(close) = find_unescaped(chars, open + 1, ']') else {
        state.skip_brackets_until = chars.len();
        return None;
    };
    if chars.get(close + 1) != Some(&'(') {
        state.skip_brackets_until = close + 1;
        return None;
    }
    let target_close = match state.next_paren {
        Some(paren) if paren >= close + 2 => paren,
        _ => {
            let Some(paren) = find_unescaped(chars, close + 2, ')') else {
                state.skip_brackets_until = chars.len();
                return None;
            };
            state.next_paren = Some(paren);
            paren
        }
    };
    let raw = &chars[close + 2..target_close];
    let start = raw
        .iter()
        .position(|character| !character.is_whitespace())
        .unwrap_or(raw.len());
    let rest = &raw[start..];
    let end = rest
        .iter()
        .position(|character| character.is_whitespace())
        .unwrap_or(rest.len());
    let mut token = &rest[..end];
    while let Some(&first) = token.first()
        && (first == '<' || first == '>')
    {
        token = &token[1..];
    }
    while let Some(&last) = token.last()
        && (last == '<' || last == '>')
    {
        token = &token[..token.len() - 1];
    }
    if token.is_empty() {
        state.skip_brackets_until = close + 1;
        return None;
    }
    let label = chars[open + 1..close].iter().collect::<String>();
    let target = token.iter().collect::<String>();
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
///
/// An internal `neha:<kind>/<id>` target keeps only its readable label (or
/// resolves a live title for an empty or raw-UUID label). Any other `neha:`
/// target degrades to its readable label and never leaks the URI.
fn push_link(out: &mut String, label: &str, target: &str, titles: &dyn EntityRefTitles) {
    let label = replace_bare_entity_uris(&strip_emphasis_markers(label), titles)
        .trim()
        .to_owned();
    if let Some((kind, id)) = parse_entity_uri(target) {
        out.push_str(&entity_link_label(&label, kind, id, target, titles));
        return;
    }
    if has_neha_scheme(target) {
        if !label.is_empty() && label != target && !has_neha_scheme(&label) {
            out.push_str(&replace_bare_uuidv7s(&label, titles));
        }
        return;
    }
    if label.is_empty() || label == target {
        out.push_str(target);
    } else {
        out.push_str(&replace_bare_uuidv7s(&label, titles));
        out.push_str(" (");
        out.push_str(target);
        out.push(')');
    }
}

/// Chooses the plain-text label for one internal entity link.
fn entity_link_label(
    label: &str,
    kind: EntityRefKind,
    id: Id,
    target: &str,
    titles: &dyn EntityRefTitles,
) -> String {
    // D1=A: the live authoritative title wins; a readable author alias is the
    // fallback when the resolver has no title, then the kind word.
    if let Some(title) = titles
        .entity(kind, id)
        .map(|title| title.trim().to_owned())
        .filter(|title| !title.is_empty())
    {
        return title;
    }
    let label = label.trim();
    if !label.is_empty()
        && label != target
        && label != id.to_string()
        && extract_bare_uuidv7s(label, 1).is_empty()
        && !has_neha_scheme(label)
    {
        return label.to_owned();
    }
    titles.fallback_label(kind)
}

fn has_neha_scheme(value: &str) -> bool {
    value
        .as_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"neha:"))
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
    use std::collections::HashMap;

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

    const ID: &str = "01890a5d-ac96-774b-bcce-b302099a8099";
    const OTHER: &str = "01890a5d-ac96-774b-bcce-b302099a80aa";

    struct FakeTitles {
        entity: HashMap<(EntityRefKind, Id), String>,
        bare: HashMap<Id, String>,
    }

    impl EntityRefTitles for FakeTitles {
        fn entity(&self, kind: EntityRefKind, id: Id) -> Option<String> {
            self.entity.get(&(kind, id)).cloned()
        }

        fn bare(&self, id: Id) -> Option<String> {
            self.bare.get(&id).cloned()
        }
    }

    fn titles() -> FakeTitles {
        FakeTitles {
            entity: HashMap::from([
                (
                    (EntityRefKind::Thread, ID.parse().unwrap()),
                    "Live thread".to_owned(),
                ),
                (
                    (EntityRefKind::Page, ID.parse().unwrap()),
                    "Live page".to_owned(),
                ),
            ]),
            bare: HashMap::from([(ID.parse().unwrap(), "Resolved session".to_owned())]),
        }
    }

    #[test]
    fn entity_links_keep_labels_and_never_expose_the_internal_uri() {
        let markdown = format!("Read [标题](neha:thread/{ID}) and [](neha:page/{ID}).");
        let plain = markdown_to_plain(&markdown);
        assert_eq!(plain, "Read 标题 and 页面.");
        assert!(!plain.contains("neha:"), "{plain}");
        assert!(!plain.contains(ID), "{plain}");

        let no_alias = markdown_to_plain(&format!("[](neha:file/{ID})"));
        assert_eq!(no_alias, "文件");
        let uuid_alias = markdown_to_plain(&format!("[{ID}](neha:task/{ID})"));
        assert_eq!(uuid_alias, "任务");
        let target_alias = markdown_to_plain(&format!("[neha:thread/{ID}](neha:thread/{ID})"));
        assert_eq!(target_alias, "话题");
    }

    #[test]
    fn live_titles_shadow_aliases_while_missing_titles_keep_them() {
        let titles = titles();
        assert_eq!(
            markdown_to_plain_with_titles(&format!("[Alias](neha:thread/{ID})"), &titles),
            "Live thread",
            "D1=A: the live authoritative title wins over an explicit alias"
        );
        assert_eq!(
            markdown_to_plain_with_titles(&format!("[](neha:thread/{ID})"), &titles),
            "Live thread"
        );
        assert_eq!(
            markdown_to_plain_with_titles(&format!("[{ID}](neha:page/{ID})"), &titles),
            "Live page"
        );
        assert_eq!(
            markdown_to_plain_with_titles(&format!("[](neha:file/{ID})"), &titles),
            "文件",
            "an unresolved empty label falls back to the kind word"
        );
        assert_eq!(
            markdown_to_plain_with_titles(&format!("[Alias](neha:file/{ID})"), &titles),
            "Alias",
            "without a live title a readable author alias is kept"
        );
        assert_eq!(
            markdown_to_plain_with_titles(&format!("[neha:file/{ID}](neha:file/{ID})"), &titles),
            "文件",
            "a URI-like author label is never exposed"
        );
    }

    #[test]
    fn bare_uuidv7s_resolve_in_prose_but_not_in_code() {
        let titles = titles();
        let prose = format!("Thread {ID} and unknown {OTHER}.");
        assert_eq!(
            markdown_to_plain_with_titles(&prose, &titles),
            format!("Thread Resolved session and unknown {OTHER}."),
            "an unresolved bare UUIDv7 stays verbatim"
        );
        assert_eq!(
            markdown_to_plain(&prose),
            prose,
            "without a resolver the raw UUID stays unchanged"
        );

        let code = format!("See `{ID}` and:\n\n```rust\nlet id = \"{ID}\";\n```\n\nThread {ID}.");
        let plain = markdown_to_plain_with_titles(&code, &titles);
        assert!(plain.contains(&format!("See {ID} and:")), "{plain}");
        assert!(plain.contains(&format!("let id = \"{ID}\";")), "{plain}");
        assert!(
            plain.ends_with("Thread Resolved session."),
            "prose outside code still resolves: {plain}"
        );

        // Ordinary long hex runs, UUIDv4s, and uppercase UUIDs stay untouched.
        let ordinary = format!(
            "{} 01890a5d-ac96-474b-bcce-b302099a8057 {}",
            "a".repeat(36),
            ID.to_uppercase()
        );
        assert_eq!(markdown_to_plain_with_titles(&ordinary, &titles), ordinary);
    }

    #[test]
    fn bare_entity_uris_resolve_in_prose_but_not_in_code_or_embedded_tokens() {
        let titles = titles();
        assert_eq!(
            markdown_to_plain_with_titles(&format!("See neha:thread/{ID} now."), &titles),
            "See Live thread now."
        );
        assert_eq!(
            markdown_to_plain_with_titles(&format!("See neha:page/{ID} now."), &titles),
            "See Live page now."
        );

        let missing =
            markdown_to_plain_with_titles(&format!("See neha:thread/{OTHER} now."), &titles);
        assert_eq!(missing, "See 话题 now.");
        assert!(!missing.contains("neha:"), "{missing}");
        assert!(!missing.contains(OTHER), "{missing}");

        for kind in EntityRefKind::ALL {
            let plain = markdown_to_plain(&format!("neha:{kind}/{ID}"));
            assert!(!plain.contains("neha:"), "{kind}: {plain}");
            assert!(!plain.contains(ID), "{kind}: {plain}");
            assert_eq!(plain, kind.default_label());
        }

        struct EnglishFallback;
        impl EntityRefTitles for EnglishFallback {
            fn entity(&self, _kind: EntityRefKind, _id: Id) -> Option<String> {
                None
            }

            fn bare(&self, _id: Id) -> Option<String> {
                None
            }

            fn fallback_label(&self, kind: EntityRefKind) -> String {
                kind.english_label().to_owned()
            }
        }
        assert_eq!(
            markdown_to_plain_with_titles(&format!("See neha:thread/{ID} now."), &EnglishFallback),
            "See Thread now.",
            "a missing title uses the resolver's localized fallback label"
        );

        let code = format!(
            "See `neha:thread/{ID}` and:\n\n```rust\nlet link = \"neha:thread/{ID}\";\n```\n\nThen neha:thread/{ID}."
        );
        let plain = markdown_to_plain_with_titles(&code, &titles);
        assert!(
            plain.contains(&format!("See neha:thread/{ID} and:")),
            "{plain}"
        );
        assert!(
            plain.contains(&format!("let link = \"neha:thread/{ID}\";")),
            "{plain}"
        );
        assert!(plain.ends_with("Then Live thread."), "{plain}");

        let embedded = format!("xneha:thread/{ID} neha:thread/{ID}extra");
        assert_eq!(
            markdown_to_plain_with_titles(&embedded, &titles),
            embedded,
            "an embedded URI-like token stays untouched"
        );

        assert_eq!(
            markdown_to_plain_with_titles(
                &format!("[neha:thread/{ID}](https://example.com)"),
                &titles
            ),
            "Live thread (https://example.com)",
            "a link label carrying a bare URI resolves it"
        );
        assert_eq!(
            markdown_to_plain_with_titles(
                &format!("[neha:thread/{ID}](neha:thread/{OTHER})"),
                &titles
            ),
            "Live thread"
        );
    }

    #[test]
    fn invalid_and_deep_link_neha_targets_do_not_leak_the_uri() {
        for markdown in [
            format!("[Deep](neha://thread/{ID})"),
            format!("[](neha://thread/{ID})"),
            format!("[Upper](NEHA://thread/{ID})"),
            format!("[Upper](NEHA:thread/{ID})"),
            "[Bad](neha:thread/not-a-uuid)".to_owned(),
            format!("[Bad](neha:user/{ID})"),
        ] {
            let plain = markdown_to_plain(&markdown);
            assert!(!plain.contains("neha:"), "{markdown} -> {plain}");
            assert!(
                !plain.to_ascii_lowercase().contains("neha:"),
                "{markdown} -> {plain}"
            );
            assert!(!plain.contains(&format!("(neha:thread/{ID})")), "{plain}");
        }
        assert_eq!(
            markdown_to_plain(&format!("[Deep](neha://thread/{ID})")),
            "Deep"
        );
        assert_eq!(
            markdown_to_plain(&format!("[Upper](NEHA://thread/{ID})")),
            "Upper"
        );
    }

    #[test]
    fn paginate_with_titles_resolves_under_the_page_footer_rules() {
        let titles = titles();
        assert_eq!(
            paginate_with_titles(&format!("[](neha:thread/{ID}) and {ID}"), &titles),
            vec!["Live thread and Resolved session".to_owned()]
        );
        assert_eq!(
            paginate(&format!("[](neha:thread/{ID})")),
            vec!["话题".to_owned()]
        );
    }

    #[test]
    fn collect_entity_ref_tokens_skips_code_and_deduplicates() {
        let text = format!(
            "[](neha:thread/{ID}) and [{ID}](neha:thread/{ID}) plus {ID} and {OTHER}.\n\
             ```\n{ID}\n```\n\
             `{OTHER}`"
        );
        let tokens = collect_entity_ref_tokens(&text);
        assert_eq!(
            tokens.explicit,
            vec![(EntityRefKind::Thread, ID.parse().unwrap())]
        );
        assert_eq!(
            tokens.bare,
            vec![ID.parse().unwrap(), OTHER.parse().unwrap()]
        );
        assert!(collect_entity_ref_tokens("plain text").is_empty());
    }

    #[test]
    fn collect_entity_ref_tokens_collects_bare_entity_uris_and_skips_code() {
        let text = format!(
            "[](neha:thread/{ID}) and neha:thread/{ID} and neha:page/{OTHER}.\n\
             `neha:task/{ID}`\n\
             ```\nneha:file/{ID}\n```"
        );
        let tokens = collect_entity_ref_tokens(&text);
        assert_eq!(
            tokens.explicit,
            vec![
                (EntityRefKind::Thread, ID.parse().unwrap()),
                (EntityRefKind::Page, OTHER.parse().unwrap()),
            ]
        );
        assert!(
            tokens.bare.is_empty(),
            "a bare URI UUID is not also a bare candidate: {:?}",
            tokens.bare
        );

        let ids: Vec<String> = (0..(MAX_ENTITY_RESOLVE_ITEMS + 4))
            .map(|index| format!("01890a5d-ac96-774b-bcce-{:012x}", 0xb000 + index))
            .collect();
        let capped = ids
            .iter()
            .map(|id| format!("neha:task/{id}"))
            .collect::<Vec<_>>()
            .join(" ");
        let tokens = collect_entity_ref_tokens(&capped);
        assert_eq!(tokens.explicit.len(), MAX_ENTITY_RESOLVE_ITEMS);
        assert_eq!(
            tokens.explicit[0],
            (EntityRefKind::Task, ids[0].parse().unwrap())
        );
        assert_eq!(
            tokens.explicit[MAX_ENTITY_RESOLVE_ITEMS - 1],
            (
                EntityRefKind::Task,
                ids[MAX_ENTITY_RESOLVE_ITEMS - 1].parse().unwrap()
            )
        );
    }

    #[test]
    fn collect_entity_ref_tokens_caps_bare_candidates_at_sixteen() {
        let ids: Vec<String> = (0..20)
            .map(|index| format!("01890a5d-ac96-774b-bcce-{:012x}", 0x9000 + index))
            .collect();
        let text = ids
            .iter()
            .map(|id| format!("line {id}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tokens = collect_entity_ref_tokens(&text);
        let expected: Vec<Id> = ids[..MAX_BARE_ENTITY_REFS_PER_MESSAGE]
            .iter()
            .map(|id| id.parse().unwrap())
            .collect();
        assert_eq!(tokens.bare, expected);
        assert!(
            collect_entity_ref_tokens(&format!("{text}\n{}", ids[0]))
                .bare
                .len()
                <= 16
        );
    }

    #[test]
    fn collect_entity_ref_tokens_caps_explicit_candidates_at_limit() {
        let ids: Vec<String> = (0..(MAX_ENTITY_RESOLVE_ITEMS + 10))
            .map(|index| format!("01890a5d-ac96-774b-bcce-{:012x}", 0xa000 + index))
            .collect();
        let text = ids
            .iter()
            .map(|id| format!("[item](neha:thread/{id})"))
            .collect::<Vec<_>>()
            .join(" ");
        let tokens = collect_entity_ref_tokens(&text);
        let expected: Vec<(EntityRefKind, Id)> = ids[..MAX_ENTITY_RESOLVE_ITEMS]
            .iter()
            .map(|id| (EntityRefKind::Thread, id.parse().unwrap()))
            .collect();
        assert_eq!(tokens.explicit, expected);
    }

    #[test]
    fn markdown_downgrade_and_token_scan_stay_linear_on_pathological_inputs() {
        let unclosed_brackets = "[".repeat(30_000);
        assert_eq!(markdown_to_plain(&unclosed_brackets), unclosed_brackets);
        assert!(collect_entity_ref_tokens(&unclosed_brackets).is_empty());

        let nested_before_link = format!("{}a] [ok](https://example.com)", "[".repeat(30_000));
        assert_eq!(
            markdown_to_plain(&nested_before_link),
            format!("{}a] ok (https://example.com)", "[".repeat(30_000))
        );

        let unmatched_stars = "*a ".repeat(20_000);
        assert_eq!(
            markdown_to_plain(&unmatched_stars),
            unmatched_stars.trim_end()
        );

        // An opening-boundary guard failure must not suppress later valid emphasis.
        assert_eq!(
            markdown_to_plain("2 * 3 *italic* and foo_bar _slanted_"),
            "2 * 3 italic and foo_bar slanted"
        );

        let unmatched_ticks: String = (1..=200)
            .map(|run| format!("{} ", "`".repeat(run)))
            .collect();
        assert_eq!(
            markdown_to_plain(&unmatched_ticks),
            unmatched_ticks.trim_end()
        );
        assert!(collect_entity_ref_tokens(&unmatched_ticks).is_empty());
        assert_eq!(
            markdown_to_plain(&format!("| {unmatched_ticks}| b |")),
            format!("{} | b", unmatched_ticks.trim())
        );

        let repeated_empty_angle_targets = format!("{})", "[a](<> ".repeat(10_000));
        assert_eq!(
            markdown_to_plain(&repeated_empty_angle_targets),
            repeated_empty_angle_targets
        );
        assert!(collect_entity_ref_tokens(&repeated_empty_angle_targets).is_empty());
    }
}
