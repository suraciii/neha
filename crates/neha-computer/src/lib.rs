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
#[cfg(feature = "daemon")]
pub mod browser;
pub mod channel;
#[cfg(feature = "daemon")]
pub mod daemon;
pub mod desktop_picker;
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

// The Computer vocabulary is defined in `neha::computer`; re-export it here so
// every historical `neha_computer::*` path keeps working.
pub use neha::coding_conversation::CodingAgentKind;
pub use neha::coding_transcript::CodingTranscriptSlice;
pub use neha::computer::*;
pub use neha::time::Timestamp;

pub use action::{
    Action, ActionResult, ActionStatus, ByteError, ComputerRuntime, ShellOutput, ToolOutput,
};
pub use channel::{
    APPEND_FILE_CAPABILITY, CHANNEL_VERSION, CODING_CONVERSATION_CAPABILITY,
    CODING_CONVERSATION_CHANNEL_VERSION, CODING_TRANSCRIPT_CAPABILITY, COMPUTER_MCP_CAPABILITY,
    ChannelCapabilities, ChannelMode, ControlEvent, DOCUMENT_ENGINE_CAPABILITY, DeviceFrame,
    FILE_EDIT_WINDOW_CAPABILITY, HelloRejectReason, HostFrame, MAX_CHANNEL_FRAME_BYTES,
    MAX_CONTROL_TEXT_BYTES, MAX_CONTROL_TEXT_CHARS, MAX_SCREEN_FRAME_BYTES, MIN_CHANNEL_VERSION,
    MIN_SPACE_CHANNEL_VERSION, PlatformOs, ProcessReadView, ProcessSignal,
    REMOTE_UPDATE_CAPABILITY, SCREEN_CHANGED_WHILE_READY, SyncedProcessSession,
    WORKSPACE_MANAGEMENT_CAPABILITY, WatchReason, WireAction, WirePicture, screen_input_is_stale,
};
pub use local::{
    DocumentPreview, LocalRuntime, MAX_RENDER_IMAGES, PreviewError, ProcessCall, ProcessChunk,
    ProcessInfo, ProcessListReply, ProcessManager, ProcessOwner, ProcessReply, ProcessScreen,
    RuntimeError, SessionEnded, SessionEvent, SessionOwner, SessionScope, WatchFired, WatchRequest,
    WatchUpdate, convert_document_preview, document_preview_available, document_preview_etag,
    workspace_is_reachable, workspace_is_writable,
};
pub use output::{
    FileContent, HEAD_BYTES, MAX_READ_BYTES, ShellExit, ShellOutcome, ShellStream, TAIL_BYTES,
    read_shell_stream, render_file, render_shell, shell_result, truncate,
};
pub use picture::{
    MAX_EDGE, MAX_PICTURE_BYTES, Picture, PictureError, encode_picture, encode_picture_owned, fit,
    is_rgb_black, is_rgb_blank,
};
pub use screen::{DesktopSettings, DesktopStream, Desktops, ScreenAddress, ScreenError};
pub use screen_driver::{DriverError, HeldInput, Pointer, ScreenDriver};

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use local::test_support;

#[cfg(all(test, unix))]
pub(crate) mod test_env {
    use std::ffi::OsString;
    use std::sync::OnceLock;
    use tokio::sync::{Mutex, MutexGuard};

    fn mutex() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    /// Serializes process-environment mutations across every unit test in this
    /// crate (both sync and async) and restores all touched keys on drop.
    pub(crate) struct EnvGuard {
        _lock: MutexGuard<'static, ()>,
        saved: Vec<(String, Option<OsString>)>,
    }

    impl EnvGuard {
        pub(crate) fn new() -> Self {
            Self {
                _lock: mutex().blocking_lock(),
                saved: Vec::new(),
            }
        }

        pub(crate) async fn lock_async() -> Self {
            Self {
                _lock: mutex().lock().await,
                saved: Vec::new(),
            }
        }

        fn remember(&mut self, key: &str) {
            if !self.saved.iter().any(|(saved, _)| saved == key) {
                self.saved.push((key.to_owned(), std::env::var_os(key)));
            }
        }

        #[allow(unsafe_code)]
        pub(crate) fn set(&mut self, key: &str, value: &str) {
            self.remember(key);
            // SAFETY: every unit-test env mutation in this crate holds `_lock`
            // and restores the original value in `Drop`.
            unsafe { std::env::set_var(key, value) };
        }

        #[allow(unsafe_code)]
        pub(crate) fn remove(&mut self, key: &str) {
            self.remember(key);
            // SAFETY: every unit-test env mutation in this crate holds `_lock`
            // and restores the original value in `Drop`.
            unsafe { std::env::remove_var(key) };
        }
    }

    impl Drop for EnvGuard {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            for (key, value) in self.saved.drain(..).rev() {
                // SAFETY: `_lock` is still held until after `drop` finishes.
                unsafe {
                    match value {
                        Some(value) => std::env::set_var(&key, value),
                        None => std::env::remove_var(&key),
                    }
                }
            }
        }
    }
}
