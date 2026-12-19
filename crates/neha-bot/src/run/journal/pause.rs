//! Test seams that pause one Bot between planning and recording a write.

/// A test seam: a test pauses one Bot's next memory write between planning it
/// and appending it, so a command can be interleaved deterministically.
#[cfg(feature = "test-support")]
pub mod memory_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    pub type MemoryPause = (Arc<Notify>, Arc<Notify>);

    static MEMORY_PAUSES: Mutex<Option<HashMap<Id, MemoryPause>>> = Mutex::new(None);

    /// Installs a pause for one Bot's next memory write; returns (reached,
    /// release). The write holds the Space's write lock while it waits.
    pub fn pause_for_test(bot: Id) -> MemoryPause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        MEMORY_PAUSES
            .lock()
            .expect("memory pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(bot, pause.clone());

        pause
    }

    static MEMORY_AFTER_PAUSES: Mutex<Option<HashMap<Id, MemoryPause>>> = Mutex::new(None);

    /// Installs a pause after one Bot's next memory write commits; returns
    /// (reached, release).
    pub fn pause_after_for_test(bot: Id) -> MemoryPause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        MEMORY_AFTER_PAUSES
            .lock()
            .expect("memory pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(bot, pause.clone());

        pause
    }

    /// Waits for the test to release a write that already committed.
    pub async fn after_append(bot: Id) {
        let pause = MEMORY_AFTER_PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&bot)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }

    /// Waits for the test to release the paused write.
    pub async fn before_append(bot: Id) {
        let pause = MEMORY_PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&bot)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }
}

/// A test seam: a test pauses one Bot's next Subagent tool call, after its
/// Model reply is recorded and before the call runs or records its answer.
#[cfg(feature = "test-support")]
pub mod subagent_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    /// The (reached, release) pair one test waits on and opens.
    pub type SubagentPause = (Arc<Notify>, Arc<Notify>);

    static SUBAGENT_PAUSES: Mutex<Option<HashMap<Id, SubagentPause>>> = Mutex::new(None);

    /// Installs a pause for one Bot's next Subagent tool call; returns
    /// (reached, release).
    pub fn pause_for_test(bot: Id) -> SubagentPause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        SUBAGENT_PAUSES
            .lock()
            .expect("subagent pause lock")
            .get_or_insert_with(HashMap::new)
            .insert(bot, pause.clone());

        pause
    }

    /// Waits before a Subagent tool call runs, when a test installed a pause.
    pub async fn before_call(bot: Id) {
        let pause = SUBAGENT_PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&bot)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }
}
