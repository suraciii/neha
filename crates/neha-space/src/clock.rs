//! The production wall and monotonic clock for Space runtimes.
//!
//! Re-exports the canonical [`SystemClock`] from [`neha_net::clock`] so Space
//! and infrastructure adapters share one operating-system clock implementation.

pub use neha_net::clock::SystemClock;
