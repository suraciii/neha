//! Per-Run recorder state that never reaches the record.
//!
//! MCP trust, the frozen system instruction, each step's call positions,
//! and the identity one started action keeps until it finishes.

use neha::id::Id;
use neha::record::ActionStatus as RecordedActionStatus;
use neha_loop::{LoopError, RecordedCall as LoopCall};

/// The MCP Servers a Run already reached through a successful call.
///
/// Loaded lazily, on the first read or write that needs it: the Run may not be
/// projected yet when it starts. Only a successful call proves a Server worth
/// trusting — a failure or timeout must not silence the next Auto review.
#[derive(Default)]
pub struct TrustedMcp {
    loaded: bool,
    servers: std::collections::HashSet<Id>,
}

impl TrustedMcp {
    /// Whether the Run's recorded Actions were already folded in.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Folds in the Run's recorded Actions, once.
    pub fn load(&mut self, servers: std::collections::HashSet<Id>) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.servers.extend(servers);
    }

    /// Whether this Server answered the Run successfully before.
    pub fn is_trusted(&self, server: Id) -> bool {
        self.servers.contains(&server)
    }

    /// Records what one finished call proved about its Server.
    ///
    /// Only a successful answer trusts a Server: a failure or timeout must not
    /// silence the next Auto review. Returns whether it trusted one, which is
    /// also the only moment the recorded set is loaded.
    pub fn observe(&mut self, server: Option<Id>, status: RecordedActionStatus) -> bool {
        if let Some(server) = server
            && matches!(status, RecordedActionStatus::Succeeded)
        {
            self.servers.insert(server);
            return true;
        }
        false
    }
}

/// The system Message a Run sends, frozen for the Provider's cache.
///
/// Built once at Run start and kept byte-identical across steps; only a
/// compaction, which cut away the history the instruction described, replaces
/// it and asks the next request to carry the new bytes.
#[derive(Default)]
pub struct InstructionState {
    frozen: Option<String>,
    static_bytes: Option<usize>,
    refresh: bool,
}

impl InstructionState {
    pub(super) fn is_set(&self) -> bool {
        self.frozen.is_some()
    }

    pub(super) fn set(&mut self, instruction: String, static_bytes: Option<usize>) -> String {
        self.frozen = Some(instruction.clone());
        self.static_bytes = static_bytes;
        instruction
    }

    pub(super) fn current(&self) -> String {
        self.frozen.clone().unwrap_or_default()
    }

    pub(super) fn replace(&mut self, instruction: String, static_bytes: Option<usize>) -> String {
        self.frozen = Some(instruction.clone());
        self.static_bytes = static_bytes;
        self.refresh = true;
        instruction
    }

    pub(super) fn static_bytes(&self) -> Option<usize> {
        self.static_bytes
    }

    pub(super) fn take_refreshed(&mut self) -> Option<String> {
        if !self.refresh {
            return None;
        }
        self.refresh = false;
        self.frozen.clone()
    }
}

/// The calls of each step, so an answer or an approval can name a call's
/// position in its step.
#[derive(Default)]
pub struct CallIndex {
    by_step: std::collections::HashMap<u32, Vec<LoopCall>>,
}

impl CallIndex {
    pub fn remember(&mut self, step: u32, calls: &[LoopCall]) {
        self.by_step.insert(step, calls.to_vec());
    }

    /// Returns the call's position among the calls of its step.
    ///
    /// The loop keeps each step's call identifiers distinct, so the position is
    /// exact; the record uses it to resume at the same call.
    pub(super) fn position(&self, step: u32, call: &LoopCall) -> Result<u32, LoopError> {
        let calls = self
            .by_step
            .get(&step)
            .ok_or_else(|| LoopError::Record("the step's calls are not recorded".to_owned()))?;
        calls
            .iter()
            .position(|known| known.call == call.call)
            .and_then(|index| u32::try_from(index).ok())
            .ok_or_else(|| LoopError::Record("the approved call is not in its step".to_owned()))
    }
}

/// What one started Action records and decides when it finishes.
pub struct ActionIdentity {
    /// The tool's recorded name.
    pub(super) tool: String,
    /// The MCP server the tool belongs to, when it has one.
    pub(super) server: Option<Id>,
    /// The Computer the action ran on, when the Space resolved one.
    ///
    /// A Computer MCP action records its source Computer even when that is the
    /// Run's Home, so taint can tell an own-machine read from a read on
    /// another granted Computer.
    pub(super) computer: Option<Id>,
    /// Whether the call read a Library Page, which taints the Run once it
    /// succeeds. A Thread read, and a failed or refused read, stays clean.
    pub(super) reads_page: bool,
    /// The `from_computer` argument a `transfer_file` call named, so finishing
    /// the copy can tell whether its source was outside this Computer.
    pub(super) transfer_from_named: Option<String>,
    /// Whether this script's installed metadata declares `externalRead`.
    pub(super) script_external_read: bool,
}

#[cfg(test)]
mod trusted_mcp_tests {
    use super::TrustedMcp;
    use neha::id::Id;

    /// The recorded Actions fold in once: a later load must not add Servers the
    /// Run never reached, and the first load must survive.
    #[test]
    fn the_recorded_set_loads_once() {
        let mut trusted = TrustedMcp::default();
        assert!(!trusted.is_loaded());

        let first = Id::new();
        trusted.load(std::iter::once(first).collect());
        assert!(trusted.is_loaded());
        assert!(trusted.is_trusted(first));

        let second = Id::new();
        trusted.load(std::iter::once(second).collect());
        assert!(!trusted.is_trusted(second));
    }

    /// Only a successful answer trusts a Server: a failure must not silence the
    /// next Auto review, and a call without a Server trusts nothing.
    #[test]
    fn only_a_successful_call_trusts_its_server() {
        use neha::record::ActionStatus as RecordedActionStatus;

        let mut trusted = TrustedMcp::default();
        let server = Id::new();

        assert!(!trusted.observe(Some(server), RecordedActionStatus::Failed));
        assert!(!trusted.is_trusted(server));
        assert!(!trusted.observe(None, RecordedActionStatus::Succeeded));
        assert!(trusted.observe(Some(server), RecordedActionStatus::Succeeded));
        assert!(trusted.is_trusted(server));
    }
}

#[cfg(test)]
mod instruction_state_tests {
    use super::InstructionState;

    /// The instruction is frozen once set, and a compaction's replacement is
    /// handed to exactly one next request.
    #[test]
    fn a_replacement_is_delivered_once() {
        let mut state = InstructionState::default();
        assert!(!state.is_set());
        assert_eq!(state.set("first".to_owned(), Some(5)), "first");
        assert_eq!(state.current(), "first");
        assert_eq!(state.static_bytes(), Some(5));
        assert_eq!(state.take_refreshed(), None);

        assert_eq!(state.replace("second".to_owned(), Some(6)), "second");
        assert_eq!(state.static_bytes(), Some(6));
        assert_eq!(state.take_refreshed(), Some("second".to_owned()));
        assert_eq!(state.take_refreshed(), None);
    }
}

#[cfg(test)]
mod call_index_tests {
    use super::CallIndex;
    use neha_loop::RecordedCall;

    fn call(id: &str) -> RecordedCall {
        RecordedCall {
            call: id.to_owned(),
            tool: "shell".to_owned(),
            server: None,
            tool_name: None,
            arguments: serde_json::json!({}),
            refused: None,
        }
    }

    /// A call's position is its index among the calls of its step.
    #[test]
    fn a_calls_position_is_its_index_in_its_step() {
        let mut index = CallIndex::default();
        index.remember(1, &[call("a"), call("b")]);
        assert_eq!(index.position(1, &call("b")).unwrap(), 1);
    }

    /// A step the loop never reported and a call outside a recorded step are
    /// distinct errors: an empty fallback must not read as "not in its step".
    #[test]
    fn an_unknown_step_or_call_is_an_error() {
        use super::LoopError;

        let mut index = CallIndex::default();
        let missing_step = index.position(2, &call("a")).unwrap_err();
        assert!(
            matches!(&missing_step, LoopError::Record(message) if message == "the step's calls are not recorded"),
            "{missing_step:?}"
        );

        index.remember(1, &[call("a")]);
        let missing_call = index.position(1, &call("z")).unwrap_err();
        assert!(
            matches!(&missing_call, LoopError::Record(message) if message == "the approved call is not in its step"),
            "{missing_call:?}"
        );
    }
}
