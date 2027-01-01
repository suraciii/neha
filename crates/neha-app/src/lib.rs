//! `neha` runs a Space and talks to its Bots from a terminal.
//!
//! The binary is a thin entry point into [`cli::run`]. [`cli`] parses the
//! command line and runs the command; [`client`] is the CLI's connection to one
//! Space; [`computer`] is the machine side of a Local Computer.

// CLI output goes through a broken-pipe-tolerant writer: a reader such as
// `head` closing the pipe ends output quietly instead of panicking through
// `std::io::stdio`. Only the binary crate's modules see these macros.
macro_rules! print {
    ($($arg:tt)*) => {{
        $crate::cli::output::write_stdout(format_args!($($arg)*), false);
    }};
}

macro_rules! println {
    () => {{
        $crate::cli::output::write_stdout(format_args!(""), true);
    }};
    ($($arg:tt)*) => {{
        $crate::cli::output::write_stdout(format_args!($($arg)*), true);
    }};
}

/// The Rust target triple this binary was compiled for.
///
/// The release manifest keys CLI artifacts by this triple, so a running
/// binary can look up the update built for its own platform.
pub const TARGET_TRIPLE: &str = env!("NEHA_TARGET_TRIPLE");

pub mod cli;
pub mod client;
pub mod computer;
pub(crate) mod direct;
pub(crate) mod host;
pub(crate) mod relay;
