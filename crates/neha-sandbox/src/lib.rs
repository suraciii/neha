//! OS process-isolation primitives shared by Neha's local runtimes.
//!
//! `neha-computer` runs a Computer's shells and managed sessions, and
//! `neha-mcp` runs stdio MCP servers; both need the same platform calls to
//! contain a process tree. This crate is their single home:
//!
//! - [`sandbox`] owns the mount rules every Linux bubblewrap sandbox shares:
//!   the host's resolver configuration must be visible inside the mount
//!   namespace without exposing `/run`.
//! - `darwin_process` (macOS) tracks a process tree that leaves its process
//!   group and ends it before the leader is reaped.
//! - `win32` (Windows) wraps the Job Object that ends a shell and every
//!   descendant when its handle closes.
//!
//! [`Identity`] states what the platform could say about one process; a
//! caller that signals never treats an unreadable answer as a gone process.
//! The crate denies `unsafe_code`; only the macOS `libproc` calls in
//! `darwin_process` and the Windows Job Object calls in `win32` locally allow
//! it because they are FFI.

pub mod sandbox;

#[cfg(target_os = "macos")]
pub mod darwin_process;

#[cfg(windows)]
pub mod win32;

/// What the platform could say about one process.
///
/// A caller that signals must not treat `Unknown` as `Gone`: a query that
/// failed says nothing about the process, which may well be alive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Identity<T> {
    /// The process exists and carries this identity.
    Live(T),
    /// No such process exists, or it is not the one the caller recorded.
    Gone,
    /// The platform could not answer.
    Unknown,
}

impl<T> Identity<T> {
    /// Returns the same answer with the identity mapped.
    pub fn map<U>(self, change: impl FnOnce(T) -> U) -> Identity<U> {
        match self {
            Self::Live(value) => Identity::Live(change(value)),
            Self::Gone => Identity::Gone,
            Self::Unknown => Identity::Unknown,
        }
    }
}
