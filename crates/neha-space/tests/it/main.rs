//! The Space's integration tests, one binary.

mod billing;
mod browser_client;
mod commands;
mod identity;
mod multiuser;
#[cfg(feature = "postgres")]
mod postgres_cluster;
mod prompt_compaction;
mod search;
mod server;
mod state_public;
mod support;
mod transfer_import;
mod workers;

pub(crate) use support::start;
pub(crate) use support::ws::next_frame;

/// Replay a legacy attachment directly to retain the old scheduling contract
/// after the attachment command was removed.
async fn legacy_attachment(
    running: &neha_space::Running,
    group: neha::id::Id,
    board: neha::id::Id,
) -> serde_json::Value {
    use neha::record::{Author, EventDraft, EventKind};
    let owner = running.test_fields().state.read().unwrap().groups[&group].owner;
    let draft = EventDraft::new(
        EventKind::GroupBoardSet,
        Author::User(owner),
        serde_json::json!({"group": group, "board": board}),
    );
    let result = running
        .append_for_test(neha_space::AppendRequest::new(
            neha::id::Id::new(),
            "legacy-attachment",
            vec![draft],
        ))
        .await
        .unwrap();
    result.events[0].data.clone()
}
