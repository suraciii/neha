//! The Computer daemon's integration tests, one binary.

// A desktop needs an X server on the machine that runs the tests.
#[cfg(target_os = "linux")]
mod screen;

// The archive transfer commands drive the real `neha-worker` binary against a
// stub object store.
#[cfg(unix)]
mod archive;

// The Worker binary test builds the `neha-worker` bin and talks to a local
// stub Space.
mod worker_bin;
