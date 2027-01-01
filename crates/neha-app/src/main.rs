//! `neha` runs a Space and talks to its Bots from a terminal.

use neha_host::HostingError;

/// The stack the whole command line runs on.
///
/// Windows gives the main thread one MiB. Parsing the command line, the
/// daemon's command future, and the synchronous capture helper all share it;
/// the helper captures a screen while the parser's structures are still on the
/// stack, and a wider command line can tip that over. Running the entry point
/// on a thread with room to spare keeps the stack independent of how many
/// commands and arguments the line grows.
const COMMAND_STACK_BYTES: usize = 8 * 1024 * 1024;

/// The exit status of a command the Space refused.
///
/// Every other error keeps the usual status 1, so a script can tell the
/// Space's own answer from a broken connection or a malformed command.
const SPACE_REFUSED: i32 = 2;

/// The exit status when a Space's saved data refused to open during startup.
///
/// `neha serve` stops before it listens so the Desktop app can offer to restore
/// the automatic backup of the local Space database.
const SPACE_DATA_REFUSED: i32 = 3;

fn main() -> anyhow::Result<()> {
    let command = std::thread::Builder::new()
        .name("main".to_owned())
        .stack_size(COMMAND_STACK_BYTES)
        .spawn(neha_app::cli::run)?;
    let result = match command.join() {
        Ok(result) => result,
        // A panic keeps its usual exit status and message.
        Err(panic) => std::panic::resume_unwind(panic),
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if is_broken_pipe(&error) => Ok(()),
        Err(error) => {
            if let Some(refusal) = error.downcast_ref::<neha_app::client::SpaceRefusal>() {
                eprintln!("Error: {refusal}");
                std::process::exit(SPACE_REFUSED);
            }
            if let Some(HostingError::SpaceRefused { space_id, reason }) =
                error.downcast_ref::<HostingError>()
            {
                eprintln!(
                    "NEHA_STARTUP_ERROR {}",
                    serde_json::json!({
                        "code": "space_store_refused",
                        "space_id": space_id,
                        "reason": reason,
                    })
                );
                std::process::exit(SPACE_DATA_REFUSED);
            }
            Err(error)
        }
    }
}

/// Whether an error is a downstream pipe closing before all output was written.
fn is_broken_pipe(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe)
    })
}
