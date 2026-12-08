//! The one case-folding rule used by search, snippets, and projection indexes.
//!
//! The Bot loop and the Space share it, so a history query and the tool that
//! parses it agree on which words repeat.

/// Folds each Unicode scalar exactly as the historical search command did.
///
/// This deliberately performs no normalization, width conversion, or
/// simplified/traditional conversion. It is also not locale-sensitive.
/// A legacy NUL becomes a sentinel so SQLite's FTS5 index can represent it
/// without making ordinary space-separated queries match the legacy text.
pub fn fold_search_text(text: &str) -> String {
    let mut folded = String::new();
    for character in text.chars() {
        extend_folded(&mut folded, character);
    }
    folded
}

/// Folds text and records the folded byte offset at which each original
/// Unicode scalar starts. Snippets use this to cut the original text without
/// maintaining a second case-folding implementation.
pub fn fold_search_text_with_offsets(text: &str) -> (String, Vec<usize>) {
    let mut folded = String::new();
    let mut starts = Vec::new();
    for character in text.chars() {
        starts.push(folded.len());
        extend_folded(&mut folded, character);
    }
    (folded, starts)
}

fn extend_folded(folded: &mut String, character: char) {
    folded.extend(normalize_search_character(character).to_lowercase());
}

/// The projection/search normalization for a legacy NUL. PostgreSQL text
/// cannot store NUL, while SQLite can; both indexes use the same sentinel so
/// old records remain searchable without changing their displayed text or
/// widening a legacy NUL into an ordinary space match.
pub fn normalize_search_character(character: char) -> char {
    if character == '\0' {
        '\u{FFFD}'
    } else {
        character
    }
}

#[cfg(test)]
mod tests {
    use super::fold_search_text;

    #[test]
    fn folding_is_unicode_scalar_based_and_not_locale_sensitive() {
        assert_eq!(fold_search_text("Grüße Σς σ ﬃ"), "grüße σς σ ﬃ");
        assert_eq!(fold_search_text("中文ＡB"), "中文ａb");
        assert_eq!(fold_search_text("%_\\"), "%_\\");
        assert_eq!(fold_search_text("before\0after"), "before\u{fffd}after");
    }
}
