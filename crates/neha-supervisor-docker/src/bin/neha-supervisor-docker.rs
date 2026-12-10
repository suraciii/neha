//! The Standalone container's Docker Supervisor.
//!
//! The image runs this binary as `neha-supervisor-docker --mode standalone`:
//! it parses the same settings as `neha supervisor` and owns the same stop and
//! shutdown path, but it links only `neha-supervisor-docker` and `neha` rather
//! than the Space, database, browser client, and CLI the desktop binary carries.

use std::process::ExitCode;

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("supervisor: cannot start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(neha_supervisor_docker::cli::Cli::main())
}
