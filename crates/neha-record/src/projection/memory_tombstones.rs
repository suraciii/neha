//! Rebuilds canonical Memory tombstone rows from a historical event stream.
//!
//! Offline migration and archive import call this to seed
//! `memory_tombstones` for a Space that predates the table. The live reducer
//! owns the same ordering and matching rules; this replays them over the
//! record alone. Existing rows can be seeded first so a rolling-upgrade
//! backfill merges them with the events it replays.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::record::{Author, Event, EventData, EventDataError, EventKind};

use crate::state::MemoryTombstoneRetire;

use super::{MemoryTombstoneRow, ProjectionRow, ProjectionRowKey};

/// Rebuilds the final `memory_tombstones` rows of one event stream.
#[derive(Default)]
pub struct MemoryTombstoneBackfill {
    entries: BTreeMap<Id, MemoryTombstoneRow>,
    tombstones: BTreeMap<ProjectionRowKey, MemoryTombstoneRow>,
}

impl MemoryTombstoneBackfill {
    /// Seeds one tombstone row already stored in the projection table.
    ///
    /// A later `memory.added` removes it only when the add is newer; a later
    /// `memory.removed` replaces it only when the removal is newer. Seeding
    /// the same row twice is idempotent.
    pub fn seed(&mut self, row: MemoryTombstoneRow) {
        self.tombstones.insert(row.key(), row);
    }

    /// Applies one recorded event in record order.
    ///
    /// Decoding uses the same [`EventKind::decode`] replay uses. A removal
    /// whose `memory.added` was already pruned away is skipped because its
    /// text is unrecoverable; a removal authored by a Bot leaves no tombstone.
    /// A re-add deletes an older tombstone while a newer tombstone survives;
    /// a removal updates only an older row, so the same event is idempotent.
    pub fn apply(&mut self, event: &Event) -> Result<(), EventDataError> {
        if !matches!(
            event.kind,
            EventKind::MemoryAdded
                | EventKind::MemoryRemoved
                | EventKind::BotDeleted
                | EventKind::UserRemoved
                | EventKind::GroupDeleted
                | EventKind::BoardDeleted
        ) {
            return Ok(());
        }
        match event.kind.decode(&event.data)? {
            EventData::MemoryAdded(added) => {
                let Some(row) = MemoryTombstoneRow::new(
                    added.bot,
                    added.scope,
                    added.scope_id,
                    added.acting,
                    &added.text,
                    event.seq,
                ) else {
                    self.entries.remove(&added.memory);
                    return Ok(());
                };
                let key = row.key();
                if self
                    .tombstones
                    .get(&key)
                    .is_some_and(|tombstone| tombstone.removed_seq < row.removed_seq)
                {
                    self.tombstones.remove(&key);
                }
                self.entries.insert(added.memory, row);
            }
            EventData::MemoryRemoved(removed) => {
                let Some(mut row) = self.entries.remove(&removed.memory) else {
                    return Ok(());
                };
                if !matches!(event.author, Author::User(_)) {
                    return Ok(());
                }
                row.removed_seq = event.seq.as_i64();
                let key = row.key();
                if self
                    .tombstones
                    .get(&key)
                    .is_none_or(|tombstone| tombstone.removed_seq < row.removed_seq)
                {
                    self.tombstones.insert(key, row);
                }
            }
            EventData::BotDeleted(deleted) => {
                self.retire(MemoryTombstoneRetire::Bot(deleted.bot));
            }
            EventData::UserRemoved(removed) => {
                self.retire(MemoryTombstoneRetire::User(removed.user));
            }
            EventData::GroupDeleted(deleted) => {
                self.retire(MemoryTombstoneRetire::Group(deleted.group));
            }
            EventData::BoardDeleted(deleted) => {
                self.retire(MemoryTombstoneRetire::Board(deleted.board));
            }
            _ => unreachable!("only Memory and permanent-deletion events reach this match"),
        }
        Ok(())
    }

    /// Returns the final tombstone rows in canonical match-key order.
    #[must_use]
    pub fn into_rows(self) -> Vec<MemoryTombstoneRow> {
        self.tombstones.into_values().collect()
    }

    fn retire(&mut self, retire: MemoryTombstoneRetire) {
        self.entries.retain(|_, row| {
            !retire.covers(&row.bot_id, &row.scope, &row.scope_id, &row.acting_user_id)
        });
        self.tombstones.retain(|_, row| {
            !retire.covers(&row.bot_id, &row.scope, &row.scope_id, &row.acting_user_id)
        });
    }
}
