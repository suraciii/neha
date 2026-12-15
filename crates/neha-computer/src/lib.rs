//! The Computer's runtime seam and the in-process runtime.
//!
//! A Bot's actions go through [`ComputerRuntime`]; the Space never runs a
//! shell or touches a Bot's files directly. [`LocalRuntime`] has two modes:
//! a managed workspace ([`new`](LocalRuntime::new)) where everything stays
//! inside one directory, and a real machine ([`machine`](LocalRuntime::machine))
//! where a Bot executes natively as the machine user: its shell inherits the
//! machine's own environment and toolchains, and its file tools reach any
//! place that user may reach. A Hosted Computer
//! ([`hosted`](LocalRuntime::hosted)) keeps the managed file rules and runs its
//! shell in a minimal bubblewrap rootfs.
//!
//! [`machine_with_hidden`](LocalRuntime::machine_with_hidden) names the
//! Computer's own configuration directories, which the file tools refuse even
//! natively, so a model cannot rewrite the channel credential or the Space's
//! record by accident. The owner's per-machine execution policy and the
//! Space's approvals are a Local Computer's governance; the runtime itself
//! presents no operating-system sandbox for one.
//!
//! A daemon opens its workspace root with
//! [`open_workspace`](LocalRuntime::open_workspace) and opens each Bot's folder
//! under that verified root with [`machine_at`](LocalRuntime::machine_at). A
//! machine needs no probe and no sandbox binary to serve a Local Computer.
//!
//! [`channel`] holds the JSON frames a real Computer and its Space exchange.
//! [`screen`] owns the desktop a Hosted Computer keeps for each Bot.
//! [`resident`] owns runtime selection and File transfers for the daemon.
//!
//! The default-off `daemon` feature adds the `daemon` module: the outbound
//! Computer channel, the Worker runtime, the Worker diagnostics, the
//! multicall `neha-worker` binary, and [`archive`], the Supervisor's internal
//! Workspace transfer commands. It stays off so `neha-space` links the runtime
//! seam without a WebSocket and TLS client stack; `neha-loop` depends only on
//! the `neha::computer` vocabulary. The `signals` module is the one
//! Ctrl-C/SIGTERM stop every daemon in the workspace installs.

pub mod action;
#[cfg(feature = "daemon")]
pub mod archive;
pub mod channel;
#[cfg(feature = "daemon")]
pub mod daemon;
#[cfg(target_os = "linux")]
pub(crate) mod ibus_input;
pub mod local;
pub mod output;
pub mod picture;
pub mod resident;
pub mod screen;
pub mod screen_backend;
pub mod screen_driver;
pub mod signals;

/// The bubblewrap mount rules shared with another crate's sandbox.
pub use neha_sandbox::sandbox;

#[cfg(windows)]
pub use neha_sandbox::win32;

/// Darwin process-tree helpers shared with another crate's sandbox.
///
/// The stdio MCP sandbox starts a server in its own process group and keeps
/// the tree that leaves that group observable, so it needs the same sampling
/// and group-kill calls this crate uses for a Computer's shell.
#[cfg(target_os = "macos")]
pub mod darwin {
    pub use neha_sandbox::darwin_process::{Tree, kill_group};
}

// The Computer vocabulary is defined in `neha::computer`; re-export it here so
// every historical `neha_computer::*` path keeps working.
pub use neha::computer::*;

pub use action::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, ShellOutput, ToolOutput,
};
pub use channel::{
    CHANNEL_VERSION, CONTROL_INPUT_VERSION, ControlEvent, DeviceFrame, HostFrame,
    LOCAL_NATIVE_VERSION, MAX_CHANNEL_FRAME_BYTES, MAX_CONTROL_TEXT_BYTES, MAX_CONTROL_TEXT_CHARS,
    MAX_SCREEN_FRAME_BYTES, MIN_CHANNEL_VERSION, PROCESS_BACKGROUND_VERSION,
    PROCESS_CWD_WAIT_VERSION, PROCESS_PEEK_VERSION, PROCESS_VERSION, PlatformOs, ProcessReadView,
    ProcessSignal, SCREEN_CHANGED_WHILE_READY, SECRET_SCREEN_VERSION, SyncedProcessSession,
    WRITE_WORKING_DIR_VERSION, WatchReason, WireAction, WirePicture, screen_input_is_stale,
};
pub use local::{
    LocalRuntime, ProcessCall, ProcessChunk, ProcessInfo, ProcessListReply, ProcessManager,
    ProcessOwner, ProcessReply, ProcessScreen, RuntimeError, SessionEnded, SessionEvent,
    SessionOwner, SessionScope, WatchFired, WatchRequest, WatchUpdate,
};
pub use output::{
    FileContent, HEAD_BYTES, MAX_READ_BYTES, ShellExit, ShellOutcome, ShellStream, TAIL_BYTES,
    read_shell_stream, render_file, render_shell, shell_result, truncate,
};
pub use picture::{MAX_EDGE, MAX_PICTURE_BYTES, Picture, PictureError, encode_picture, fit};
pub use screen::{DesktopSettings, DesktopStream, Desktops, ScreenAddress, ScreenError};
pub use screen_driver::{DriverError, HeldInput, Pointer, ScreenDriver};

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use local::test_support;
