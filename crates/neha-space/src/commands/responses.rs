//! The typed answers of the command surface, re-exported from [`neha_space_api`].

pub use neha_space_api::responses::*;

#[cfg(test)]
mod tests {
    #[test]
    fn result_map_covers_every_command_variant() {
        // `CommandCall` has one result-map entry per variant. The exhaustive
        // match in `neha_space_api::responses` proves every variant has an arm;
        // update this pin with the next variant so a missing map entry fails.
        assert_eq!(
            super::commands().len(),
            197,
            "the result map and the CommandCall variants disagree"
        );
    }
}
