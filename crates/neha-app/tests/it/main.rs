//! The CLI's integration tests, one binary.

mod cli;
mod diagnostics;

#[cfg(unix)]
mod cli_grant;
mod client;
mod computer;
mod deployment;
mod host;

#[cfg(all(feature = "postgres", unix))]
mod migrate_db;
