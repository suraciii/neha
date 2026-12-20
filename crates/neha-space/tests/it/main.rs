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
mod transfer_import;
mod workers;

use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use neha::surface::ServerFrame;
use neha_space::home::Home;
use neha_space::{Running, ServerError};
use tokio_tungstenite::tungstenite::Message;

pub(crate) type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Replay a legacy attachment directly to retain the old scheduling contract
/// after the attachment command was removed.
async fn legacy_attachment(
    running: &Running,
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

/// Starts a Space on a home, waiting while the previous Space still holds it.
///
/// A stop releases the home lock when the last server handle drops; that can
/// trail the stop by a moment while a connection or queue task finishes. A
/// real restart is a new process, which never overlaps the old one; the
/// fixture waits the same way instead of racing the previous Space's teardown.
pub(crate) async fn start(home: Home, port: u16) -> Result<Running, ServerError> {
    const WAIT: Duration = Duration::from_secs(10);
    let deadline = Instant::now() + WAIT;
    loop {
        match neha_space::start(home.clone(), port).await {
            Err(ServerError::HomeLock(neha_space::HomeLockError::Busy))
                if Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            result => return result,
        }
    }
}

/// Reads the next decoded server frame.
///
/// With a timeout the test fails when no frame arrives in time; without one
/// it waits for the connection to answer, as the protocol suites expect.
pub(crate) async fn next_frame(socket: &mut Socket, timeout: Option<Duration>) -> ServerFrame {
    loop {
        let message = match timeout {
            Some(timeout) => tokio::time::timeout(timeout, socket.next())
                .await
                .unwrap_or_else(|_| panic!("no frame within {timeout:?}"))
                .unwrap()
                .unwrap(),
            None => socket.next().await.unwrap().unwrap(),
        };
        let Message::Text(text) = message else {
            continue;
        };
        return serde_json::from_str(text.as_str()).unwrap();
    }
}
