//! Test seams that pause one Bot between planning and recording a write.

/// A test seam: a test pauses one Bot's next memory write between planning it
/// and appending it, so a command can be interleaved deterministically.
#[cfg(feature = "test-support")]
pub mod memory_pause {
    use neha::id::Id;

    static MEMORY_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

    /// Installs a pause for one Bot's next memory write. The write holds the Space's write lock while it waits.
    pub fn pause_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
        MEMORY_PAUSES.arm(bot)
    }

    static MEMORY_AFTER_PAUSES: neha_record::pause::PauseMap<Id> =
        neha_record::pause::PauseMap::new();

    /// Installs a pause after one Bot's next memory write commits.
    pub fn pause_after_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
        MEMORY_AFTER_PAUSES.arm(bot)
    }

    /// Waits for the test to release a write that already committed.
    pub async fn after_append(bot: Id) {
        MEMORY_AFTER_PAUSES.hit(&bot).await;
    }

    /// Waits for the test to release the paused write.
    pub async fn before_append(bot: Id) {
        MEMORY_PAUSES.hit(&bot).await;
    }
}

/// A test seam: a test pauses one Bot's next Subagent tool call, after its
/// Model reply is recorded and before the call runs or records its answer.
#[cfg(feature = "test-support")]
pub mod subagent_pause {
    use neha::id::Id;

    static SUBAGENT_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

    /// Installs a pause for one Bot's next Subagent tool call.
    pub fn pause_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
        SUBAGENT_PAUSES.arm(bot)
    }

    /// Waits before a Subagent tool call runs, when a test installed a pause.
    pub async fn before_call(bot: Id) {
        SUBAGENT_PAUSES.hit(&bot).await;
    }
}

/// A test seam: a test pauses one Bot's history read after its query finished
/// and before the write-lock recheck, so a Grant can be revoked in between.
#[cfg(feature = "test-support")]
pub mod replay_pause {
    use neha::id::Id;

    static REPLAY_PAUSES: neha_record::pause::PauseMap<Id> = neha_record::pause::PauseMap::new();

    /// Installs a pause for one Bot's next history read before its recheck.
    pub fn pause_for_test(bot: Id) -> neha_record::pause::PauseGuard<Id> {
        REPLAY_PAUSES.arm(bot)
    }

    /// Waits before the history answer's write-lock recheck.
    pub async fn before_recheck(bot: Id) {
        REPLAY_PAUSES.hit(&bot).await;
    }
}
