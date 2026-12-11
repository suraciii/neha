//! The typed answers of the command surface, re-exported from [`neha_space_api`].

pub use neha_space_api::responses::*;

#[cfg(test)]
mod tests {
    #[test]
    fn result_map_covers_every_admission_arm() {
        assert_eq!(
            super::commands().len(),
            crate::commands::admission::SPEC_ARMS,
            "the result map and the command admission arms disagree"
        );
    }
}
