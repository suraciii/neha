//! The CLI's integration tests, one binary.

mod cli;
mod cli_ssh;
mod diagnostics;

#[cfg(unix)]
mod cli_grant;
mod client;
mod computer;
mod deployment;
#[cfg(feature = "postgres")]
mod gateway;
mod host;
#[cfg(feature = "postgres")]
mod pg_fixture;
mod single_space;
mod supervisor;

#[cfg(all(feature = "postgres", unix))]
mod migrate_db;
