//! The queue of runs, one pump per Bot.
//!
//! The record is the queue: a run enters it as `neha.run.queued`, and a Bot's
//! pump starts the waiting run with the smallest cursor. A pump wakes when a
//! run is admitted, when the Space starts, and when a Computer connects or
//! leaves, then drains everything its Bot has waiting before it sleeps again.
//! Losing a wake-up or replacing a pump therefore never strands a run: the next
//! wake, and the next start of the Space, read the backlog from the record.
//!
//! Only a reset, Local Automation whose machine is offline, or a Local
//! resume that would verify an approved Computer Action or unfinished
//! `write_file` holds the queue. An offline Home no longer blocks a textual
//! Run; the first Computer tool answers with the lazy-bind refusal.
//!
//! One pump works the runs of one Bot at a time. A run it cannot prepare, or
//! one it cannot finish, is recorded by the pump itself; a recoverable store
//! failure backs off and retries while the Space stays open, and the next
//! start of the Space recovers anything a closing Space left behind.

mod compaction;
mod delivery;
mod dispatch;
mod first_use;
mod guards;
mod pump;
mod types;

#[cfg(test)]
mod background_compaction_tests;
#[cfg(test)]
mod delivery_guard_tests;
#[cfg(test)]
mod tests;

pub(crate) use compaction::*;
pub use delivery::*;
pub use dispatch::{
    DEFAULT_SUBAGENT_LAUNCH_INTERVAL, DEFAULT_SUBAGENT_WARMUP_TIMEOUT,
    PROVIDER_RATE_LIMIT_RECOVERY_DELAY, PROVIDER_RATE_LIMIT_RECOVERY_STEP_INTERVAL,
    PROVIDER_RATE_LIMIT_SHRINK_INTERVAL,
};
pub(crate) use dispatch::{DispatchAttempt, SubagentDispatch};
pub use first_use::*;
pub use guards::*;
pub use pump::*;
pub use types::*;
