//! Which Bots use a Computer, and the roster its owner may read.

use std::collections::HashSet;

use neha::id::Id;
use neha_record::state::{ComputerView, State};

/// Returns how many Bots use a Computer.
pub(crate) fn bots_on(state: &State, computer: Id) -> usize {
    state
        .bots
        .values()
        .filter(|bot| bot.computer == computer)
        .count()
}

/// The Bots that use one Computer, across Home Bots and granted Bots.
pub(crate) fn computer_users(state: &State, computer: Id) -> HashSet<Id> {
    state
        .bots
        .values()
        .filter(|bot| bot.computer == computer)
        .map(|bot| bot.id)
        .chain(state.granted_bots(computer))
        .collect()
}

/// Fills the Bots a Computer's owner may see on one Computer.
///
/// Only the owner learns which Bots live there or may use it: the roster names
/// the owner's other machines and Bots, so a reader who is not the owner reads
/// no roster at all.
pub(crate) fn fill_computer_roster(state: &State, view: &mut ComputerView, viewer: Id) {
    if view.owner != viewer {
        view.home_bots.clear();
        view.granted_bots.clear();
        return;
    }
    let mut home: Vec<Id> = state
        .bots
        .values()
        .filter(|bot| bot.computer == view.id)
        .map(|bot| bot.id)
        .collect();
    home.sort_by_key(|id| id.to_string());
    view.home_bots = home;
    view.granted_bots = state.granted_bots(view.id);
}
