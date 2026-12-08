//! The Space's integration tests, one binary.

mod browser_client;
mod commands;
mod identity;
mod multiuser;
mod passkey;
mod postgres_cluster;
mod postgres_hosting_takeover;
mod postgres_stateless_host;
mod search;
mod server;
mod state_public;
mod workers;

use std::time::{Duration, Instant};

use neha_space::home::Home;
use neha_space::{Running, ServerError};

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
