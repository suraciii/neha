//! Shared search text rules.

mod fold;

pub(crate) use fold::{
    fold_search_text, fold_search_text_with_offsets, normalize_search_character,
};
