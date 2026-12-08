//! Shared search text rules.
//!
//! The rule lives in the domain crate so the loop and the Space fold the same
//! way.

pub(crate) use neha::search::{
    fold_search_text, fold_search_text_with_offsets, normalize_search_character,
};
