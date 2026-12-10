//! The `neha supervisor` command: the Docker Worker backend (Local and Standalone).
//!
//! The command line, configuration mapping, stop handling, and shutdown live in
//! `neha_supervisor_docker::cli`, the same front end the Standalone container's
//! `neha-supervisor-docker` binary runs. Keeping one implementation means a
//! desktop Local Space and a Standalone deployment parse their settings and
//! stop the same way.

pub(super) use neha_supervisor_docker::cli::{Supervisor, run};
