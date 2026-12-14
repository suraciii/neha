//! The Computer's integration tests, one binary.

// The local runtime's tests build a runtime for the machine they run on: they
// use unix symlinks, permissions, and sandbox helpers, so they only exist on
// unix. Windows has its own cases in `windows_shell`.
#[cfg(unix)]
mod local;

// A desktop needs an X server on the machine that runs the tests.
#[cfg(target_os = "linux")]
mod screen;

// The archive transfer commands drive the real `neha-worker` binary against a
// stub object store; they need the `daemon` feature's bin and Unix file
// semantics.
#[cfg(all(unix, feature = "daemon"))]
mod archive;

// The Worker binary test builds the `daemon` feature's bin and talks to a
// local stub Space.
#[cfg(feature = "daemon")]
mod worker_bin;

#[cfg(windows)]
mod windows_machine;
#[cfg(windows)]
mod windows_shell;
