//! The actions a Computer can run and what they return.
//!
//! The vocabulary lives in [`neha::computer`]; this module keeps the
//! historical `neha_computer::action` path stable for the concrete runtimes.

pub use neha::computer::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, ToolOutput,
};
pub use neha::record::ShellOutput;
