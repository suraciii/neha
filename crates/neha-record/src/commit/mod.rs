//! Command commit planning and pure commit helpers.
//!
//! One append records a command's events, result, confirmations, and Vault
//! value changes in the Store's transaction. After a new append succeeds, the
//! same events update the in-process projection; a replay leaves that projection
//! untouched.

use neha::id::Id;

use crate::state::StateRef;
use crate::store::VaultValueWrite;

mod plan;
pub use plan::{
    ApprovalRoutingMeta, CommitPlan, CommitPlanError, CommitRoutingMeta, PageRoutingMeta,
    QuestionRoutingMeta, RunRoutingMeta, TaskRoutingMeta, VaultRequestRoutingMeta,
};

/// Returns the value rows one Run's end deletes: its one-off entries.
///
/// The record's `RunFinished` drops the entries from the projection; the
/// caller deletes the sealed rows in the same transaction, so a restart never
/// leaves a value with no entry.
pub fn ephemeral_vault_deletes(state: StateRef<'_>, run: Id) -> Vec<VaultValueWrite> {
    state.read().ok().map_or_else(Vec::new, |state| {
        state
            .ephemeral_vault_entries(run)
            .into_iter()
            .map(|entry| VaultValueWrite::Delete { entry: entry.entry })
            .collect()
    })
}

/// Adds one finished Run's one-off value deletes to a commit's Vault writes.
///
/// The caller writes the `RunFinished` event, so it can never forget the rows:
/// the store derives them from the event itself. A row a command already
/// deletes in the same transaction is left alone.
pub fn add_ephemeral_vault_deletes(
    state: StateRef<'_>,
    run: Id,
    writes: &mut Vec<VaultValueWrite>,
) {
    for write in ephemeral_vault_deletes(state, run) {
        let VaultValueWrite::Delete { entry } = &write else {
            continue;
        };
        if writes.iter().any(
            |known| matches!(known, VaultValueWrite::Delete { entry: deleted } if deleted == entry),
        ) {
            continue;
        }
        writes.push(write);
    }
}
