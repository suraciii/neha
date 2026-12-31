//! Re-export of the neutral clock seam from [`neha::clock`].
//!
//! The trait, timeout extensions, interval timer, and deterministic
//! `ManualClock` live in `neha::clock` so every domain and infrastructure
//! crate shares one time contract; this module preserves backwards-compatible
//! imports for existing callers.

pub use neha::clock::*;
