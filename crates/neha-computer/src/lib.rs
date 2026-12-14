//! The Computer's runtime seam and the in-process runtime.
//!
//! A Bot's actions go through [`ComputerRuntime`]; the Space never runs a
//! shell or touches a Bot's files directly. [`LocalRuntime`] has two modes:
//! a managed workspace
//! ([`new`](LocalRuntime::new)) where everything stays inside one directory,
//! and a real machine ([`machine`](LocalRuntime::machine)) where a granted Bot
//! reads its Workspace, its grants, a selected toolchain, and the system's
//! runtime environment, writes its folder, its read-write grants, and the
//! run's own directory, and runs its shell under bubblewrap, Seatbelt, or the
//! Windows restricted token. [`machine_with_hidden`](LocalRuntime::machine_with_hidden)
//! also hides given root directories from both paths, so a Bot cannot read the
//! Computer's own channel credential, and
//! [`with_read_isolation`](LocalRuntime::with_read_isolation) states the
//! machine user's home and the user-sensitive paths a granted Bot never reads.
//! The owner can give a Bot full access instead
//! ([`with_machine_access`](LocalRuntime::with_machine_access)): the shell then
//! runs with no sandbox, and the file tools use the machine user's own rights.
//!
//! A daemon opens its workspace root with
//! [`open_workspace`](LocalRuntime::open_workspace), checks the machine with
//! [`probe_sandbox`](LocalRuntime::probe_sandbox), and opens each Bot's folder
//! under that verified root with [`machine_at`](LocalRuntime::machine_at). A
//! real Bot folder is never a symlink, and a folder holding a hard link, a
//! symlink, or a special file is refused. A Bot the owner gave full access is
//! opened with [`full_access`](LocalRuntime::full_access) instead, which scans
//! nothing and probes no sandbox: the Bot has the machine user's own rights.
//!
//! [`channel`] holds the JSON frames a real Computer and its Space exchange.
//! [`screen`] owns the desktop a Hosted Computer keeps for each Bot.
//! [`resident`] owns runtime selection and File transfers for the daemon.
//!
//! The default-off `daemon` feature adds the `daemon` module: the outbound
//! Computer channel, the Worker runtime, the Worker diagnostics, and the
//! multicall `neha-worker` binary. It stays off so `neha-loop` and
//! `neha-space` link the runtime seam without a WebSocket and TLS client
//! stack. The `signals` module is the one Ctrl-C/SIGTERM stop every daemon in
//! the workspace installs.

pub mod action;
pub mod channel;
#[cfg(feature = "daemon")]
pub mod daemon;
pub mod local;
pub mod output;
pub mod picture;
pub mod resident;
pub mod sandbox;
pub mod screen;
pub mod screen_backend;
pub mod screen_driver;
pub mod signals;

#[cfg(windows)]
pub mod win32;

/// Darwin process-tree helpers shared with another crate's sandbox.
///
/// The stdio MCP sandbox starts a server in its own process group and keeps
/// the tree that leaves that group observable, so it needs the same sampling
/// and group-kill calls this crate uses for a Computer's shell.
#[cfg(target_os = "macos")]
pub mod darwin {
    pub use crate::local::darwin_process::{Tree, kill_group};
}

pub use action::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, ShellOutput, ToolOutput,
};
pub use channel::{
    CHANNEL_VERSION, ControlEvent, DeviceFrame, HostFrame, MAX_CHANNEL_FRAME_BYTES,
    MAX_SCREEN_FRAME_BYTES, PROCESS_BACKGROUND_VERSION, PROCESS_CWD_WAIT_VERSION,
    PROCESS_PEEK_VERSION, PROCESS_VERSION, ProcessReadView, ProcessSignal,
    SCREEN_CHANGED_WHILE_READY, SECRET_SCREEN_VERSION, SyncedProcessSession, WatchReason,
    WireAction, WirePicture, screen_input_is_stale,
};
pub use local::{
    LocalRuntime, MachineAccess, ProcessCall, ProcessChunk, ProcessInfo, ProcessListReply,
    ProcessManager, ProcessOwner, ProcessReply, ProcessScreen, ReadIsolation, RuntimeError,
    SessionEnded, SessionEvent, SessionOwner, SessionScope, WatchFired, WatchRequest, WatchUpdate,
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
