//! The Space's process-local runtime state.
//!
//! These values are deliberately absent from `State` and snapshots: the
//! address this Space answers at once it is bound, the authoritative Hosted
//! Workspace roots, and the in-flight Workspace reset marks. The record
//! remains the authority for everything that must survive a restart. The Bot
//! domain's own process-local state lives in `neha-bot`; the two never mix.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use neha::id::Id;

use super::window_preview::WindowPreviewCache;

/// The runtime state shared by commands, Run pumps, and background workers.
pub(crate) type SharedRuntime = Arc<Mutex<RuntimeEphemeralState>>;

/// Maximum number of recent local definite-failure reset command ids kept per
/// Space so an immediate same-id retry skips remote takeover grace without
/// unbounded memory growth.
const MAX_FAILED_RESET_COMMANDS: usize = 256;

/// The Space values that are deliberately absent from `State` and snapshots.
#[derive(Default)]
pub(crate) struct RuntimeEphemeralState {
    /// Process-local application window pictures. These never enter State,
    /// snapshots, the record, Blobs, or Model context.
    pub window_previews: WindowPreviewCache,
    /// The address this Space answers at, once it is bound.
    pub url: Option<String>,
    /// Hosted Computers whose Workspaces are being reset.
    pub resetting_computers: HashSet<Id>,
    /// Hosted Computers whose reset outcome is still unknown to this process.
    ///
    /// A Supervisor request may still be clearing the Workspace after the
    /// original command already answered. The reset mark alone keeps Runs out;
    /// this marker additionally tells a same-id retry that the recorded row's
    /// NULL result is an in-doubt outcome, not a failed attempt it may take
    /// over. It is process-local with the mark it qualifies and is cleared
    /// when the worker manager resolves the outcome.
    pub unknown_resets: HashSet<Id>,
    /// Process-local owners of unsettled reset command ids for this Space.
    ///
    /// Scoped per Space so one tenant's in-flight reset can never block or
    /// observe another Space that happens to use the same command id.
    pub reset_claims: HashMap<Id, Arc<tokio::sync::Notify>>,
    /// Reset command ids that failed definitively in this Space process.
    ///
    /// A same-id retry of one of these commands knows no remote replica owns
    /// the unsettled row and skips the remote takeover grace sleep.
    pub failed_reset_commands: VecDeque<Id>,
    /// The authoritative Hosted Workspace roots for this process.
    pub hosted_workspaces: HashMap<Id, PathBuf>,
    /// The working directory each Run pinned on each Computer when it started.
    ///
    /// Keyed by the Run and its Computer. Process-local: a Run resumed after a
    /// Space restart falls back to the live greeting or the recorded Workspace.
    pub run_workspaces: HashMap<(Id, Id), String>,
}

impl RuntimeEphemeralState {
    /// Returns a Hosted Computer's process-local Workspace root.
    pub fn hosted_workspace(&self, computer: Id) -> Option<&PathBuf> {
        self.hosted_workspaces.get(&computer)
    }

    /// Records the authoritative Workspace root for a Hosted Computer.
    pub fn insert_hosted_workspace(&mut self, computer: Id, workspace: PathBuf) {
        self.hosted_workspaces.insert(computer, workspace);
    }

    /// Forgets a Hosted Computer's process-local Workspace root.
    pub fn remove_hosted_workspace(&mut self, computer: Id) {
        self.hosted_workspaces.remove(&computer);
    }

    /// Returns the working directory one Run pinned on one Computer.
    pub fn run_workspace(&self, run: Id, computer: Id) -> Option<String> {
        self.run_workspaces.get(&(run, computer)).cloned()
    }

    /// Records the working directory one Run pinned on one Computer.
    pub fn insert_run_workspace(&mut self, run: Id, computer: Id, workspace: String) {
        self.run_workspaces.insert((run, computer), workspace);
    }

    /// Drops the pinned directories of Runs the predicate does not keep.
    pub fn retain_run_workspaces(&mut self, keep: impl Fn(Id) -> bool) {
        self.run_workspaces.retain(|(run, _), _| keep(*run));
    }

    /// Returns whether a Hosted Computer's Workspace is being reset.
    pub fn is_resetting(&self, computer: Id) -> bool {
        self.resetting_computers.contains(&computer)
    }

    /// Returns whether a Hosted Computer's reset outcome is still unknown.
    pub fn is_unknown_reset(&self, computer: Id) -> bool {
        self.unknown_resets.contains(&computer)
    }

    /// Marks a Hosted Computer's reset as started with an unknown outcome.
    ///
    /// Only records the doubt while this Computer still holds its reset mark:
    /// a late cancellation cleanup cannot poison `unknown_resets` after
    /// recovery already cleared the mark.
    ///
    /// The mark stays until the worker manager learns whether the Supervisor
    /// finished, so a retry cannot take the unconfirmed command row over and
    /// clear the Workspace a second time.
    pub fn mark_unknown_reset(&mut self, computer: Id) {
        if self.resetting_computers.contains(&computer) {
            self.unknown_resets.insert(computer);
        }
    }

    /// Records that a claimed reset command failed definitively in this Space
    /// process so a same-id retry skips waiting for a remote owner.
    pub fn mark_reset_failed(&mut self, command: Id) {
        if self.failed_reset_commands.contains(&command) {
            return;
        }
        if self.failed_reset_commands.len() >= MAX_FAILED_RESET_COMMANDS {
            self.failed_reset_commands.pop_front();
        }
        self.failed_reset_commands.push_back(command);
    }

    /// Consumes the local definite-failure marker for one reset command id.
    pub fn take_reset_failed(&mut self, command: Id) -> bool {
        let Some(pos) = self
            .failed_reset_commands
            .iter()
            .position(|&existing| existing == command)
        else {
            return false;
        };
        self.failed_reset_commands.remove(pos);
        true
    }

    /// Marks a Hosted Computer's Workspace as being reset.
    pub fn begin_reset(&mut self, computer: Id) {
        self.resetting_computers.insert(computer);
    }

    /// Clears the reset mark once the Workspace is ready again.
    ///
    /// Clearing the mark also clears the unknown-outcome marker: every path
    /// that ends a reset ends its doubt, whether the manager confirmed the
    /// Supervisor's result or a definite failure released the Computer. The
    /// command row itself is settled separately when the Space knows the
    /// answer; a released mark without a settled row is exactly the retryable
    /// state a replay may take over.
    pub fn end_reset(&mut self, computer: Id) {
        self.resetting_computers.remove(&computer);
        self.unknown_resets.remove(&computer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_marks_are_process_local_and_idempotent() {
        let computer = Id::new();
        let mut runtime = RuntimeEphemeralState::default();
        // Marking unknown without an active reset mark must be a no-op so a
        // late cancellation cannot permanently poison `unknown_resets`.
        runtime.mark_unknown_reset(computer);
        assert!(!runtime.is_unknown_reset(computer));

        runtime.begin_reset(computer);
        runtime.begin_reset(computer);
        assert!(runtime.is_resetting(computer));
        assert!(!runtime.is_unknown_reset(computer));
        runtime.mark_unknown_reset(computer);
        assert!(runtime.is_unknown_reset(computer));
        assert!(
            runtime.is_resetting(computer),
            "an unknown outcome keeps the reset mark held"
        );
        runtime.end_reset(computer);
        runtime.end_reset(computer);
        assert!(!runtime.is_resetting(computer));
        assert!(!runtime.is_unknown_reset(computer));

        runtime.mark_unknown_reset(computer);
        assert!(
            !runtime.is_unknown_reset(computer),
            "marking unknown after end_reset must not poison the Computer"
        );

        let command = Id::new();
        assert!(!runtime.take_reset_failed(command));
        runtime.mark_reset_failed(command);
        assert!(runtime.take_reset_failed(command));
        assert!(!runtime.take_reset_failed(command));
    }
}
